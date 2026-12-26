//! The stylesheet and page scripts.
//!
//! They are addressed by a hash of their content, so browsers keep them until a new
//! build changes them. They hold no owner data and need no session.

use crate::AppState;
use axum::{
    Router,
    extract::{Path, Query},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock},
};

const CSS: &str = "text/css; charset=utf-8";
const JS: &str = "text/javascript; charset=utf-8";

/// Every stylesheet, in cascade order. `(file, content)`.
const STYLES: [(&str, &str); 13] = [
    ("tokens", include_str!("styles/tokens.css")),
    ("base", include_str!("styles/base.css")),
    ("components", include_str!("styles/components.css")),
    ("shell", include_str!("styles/shell.css")),
    ("kit", include_str!("styles/kit.css")),
    ("home", include_str!("styles/home.css")),
    ("memory", include_str!("styles/memory.css")),
    ("chat", include_str!("styles/chat.css")),
    ("mac", include_str!("styles/mac.css")),
    ("access", include_str!("styles/access.css")),
    ("settings", include_str!("styles/settings.css")),
    ("agents", include_str!("agents/style.css")),
    ("live", include_str!("live/style.css")),
];

/// Dark values for the roles in `tokens.css`.
const DARK: &str = include_str!("styles/dark.css");

/// One stylesheet for both ways to be dark: the device says so and nothing was chosen in Orbit, or
/// dark was chosen.
fn stylesheet() -> String {
    let device = DARK.replace(":root", ":root:not([data-theme])");
    let chosen = DARK.replace(":root", ":root[data-theme=\"dark\"]");
    format!(
        "{}\n@media (prefers-color-scheme: dark) {{\n{device}}}\n{chosen}",
        STYLES.map(|(_, css)| css).join("\n")
    )
}

struct Asset {
    kind: &'static str,
    body: String,
    version: String,
}

static ASSETS: LazyLock<HashMap<&'static str, Asset>> = LazyLock::new(|| {
    let agents = [
        include_str!("agents/workspace.js"),
        include_str!("agents/live.js"),
        include_str!("agents/improve.js"),
    ]
    .join("\n");
    [
        ("orbit.css", CSS, stylesheet()),
        ("access.js", JS, include_str!("security/access.js").into()),
        ("activity.js", JS, include_str!("activity.js").into()),
        ("agents.js", JS, agents),
        ("chat.js", JS, include_str!("chat/live.js").into()),
        ("home.js", JS, include_str!("home.js").into()),
        ("live.js", JS, include_str!("live/control.js").into()),
        (
            "notifications.js",
            JS,
            [
                include_str!("agents/notifications.js"),
                include_str!("install/register.js"),
            ]
            .join("\n"),
        ),
        ("pad.js", JS, include_str!("pad.js").into()),
        ("phone.js", JS, include_str!("install/register.js").into()),
    ]
    .into_iter()
    .map(|(name, kind, body)| {
        let digest = orbit_core::sha256(body.as_bytes());
        let version = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
        (name, Asset { kind, body, version })
    })
    .collect()
});

/// The versioned address of a stylesheet or script.
pub(super) fn url(name: &str) -> String {
    format!("/ui/assets/{name}?v={}", ASSETS[name].version)
}

#[derive(serde::Deserialize)]
struct Version {
    #[serde(default)]
    v: String,
}

async fn asset(Path(name): Path<String>, Query(asked): Query<Version>) -> Response {
    let Some(asset) = ASSETS.get(name.as_str()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // A page from an older build must not pin this build's file under the old address.
    let cache = if asked.v == asset.version {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    (
        [
            (header::CONTENT_TYPE, asset.kind),
            (header::CACHE_CONTROL, cache),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        asset.body.as_str(),
    )
        .into_response()
}

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new().route("/ui/assets/{name}", get(asset))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(css: &str, name: &str) -> [f64; 3] {
        let at = css.find(&format!("--md-{name}: #")).expect(name);
        let hex = css[at..].split('#').nth(1).unwrap();
        [0, 2, 4].map(|i| {
            let c = f64::from(u8::from_str_radix(&hex[i..i + 2], 16).unwrap()) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        })
    }

    fn contrast(a: [f64; 3], b: [f64; 3]) -> f64 {
        let light = |c: [f64; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2] + 0.05;
        let (a, b) = (light(a), light(b));
        a.max(b) / a.min(b)
    }

    /// WCAG 2.2 AA: 4.5:1 for text, 3:1 for control outlines.
    #[test]
    fn colour_roles_meet_contrast_in_light_and_dark() {
        for theme in [STYLES[0].1, DARK] {
            for role in ["primary", "secondary", "tertiary", "error", "warning"] {
                for (ink, paper) in [
                    (format!("on-{role}"), role.to_string()),
                    (format!("on-{role}-container"), format!("{role}-container")),
                ] {
                    let ratio = contrast(token(theme, &ink), token(theme, &paper));
                    assert!(ratio >= 4.5, "{ink} on {paper}: {ratio:.2}");
                }
            }
            for ink in ["on-surface", "on-surface-variant", "primary", "error", "warning"] {
                for paper in [
                    "surface",
                    "surface-container-low",
                    "surface-container",
                    "surface-container-high",
                ] {
                    let ratio = contrast(token(theme, ink), token(theme, paper));
                    assert!(ratio >= 4.5, "{ink} on {paper}: {ratio:.2}");
                }
            }
            let ratio = contrast(token(theme, "outline"), token(theme, "surface"));
            assert!(ratio >= 3.0, "outline: {ratio:.2}");
        }
    }

    /// A chosen theme wins over the device's, whichever way round they are.
    #[test]
    fn a_chosen_theme_wins_over_the_device() {
        let css = stylesheet();
        let (always, device) = css.split_once("@media (prefers-color-scheme: dark)").unwrap();
        assert!(!always.contains("#8dd5b1"));
        assert!(device.contains(":root:not([data-theme]) {") && device.contains(":root[data-theme=\"dark\"] {"));
        assert_eq!(device.matches("--md-surface: #0f1511").count(), 2);
        assert!(!DARK.replacen(":root", "", 1).contains(":root"));
    }

    /// Styles take colour and type from `tokens.css`.
    #[test]
    fn redesigned_styles_use_tokens_only() {
        for (name, css) in STYLES {
            if name == "tokens" {
                continue;
            }
            for (i, line) in css.lines().enumerate() {
                let raw = line.split_once('#').is_some_and(|(before, after)| {
                    before.contains(':') && after.len() >= 3 && after.as_bytes()[..3].iter().all(u8::is_ascii_hexdigit)
                }) || ["rgb(", "rgba(", "hsl("].iter().any(|f| line.contains(f));
                let size = line.contains("font-size:") && !line.contains("inherit") && !line.contains("em;");
                assert!(!raw && !size, "{name}.css:{} {line}", i + 1);
            }
        }
    }
}
