//! Light or dark. Orbit follows the device unless the owner chose one in Settings.
//!
//! The choice is a cookie, so each device keeps its own and pages open in it at once without a
//! script. It says nothing about the owner and grants nothing.

use super::*;
use axum::{extract::Request, middleware::Next};

const COOKIE: &str = "orbit_theme";
/// Browsers keep a cookie for 400 days at most.
const AGE: u32 = 400 * 24 * 60 * 60;
pub(super) const ADDRESS: &str = "/ui/settings/appearance";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

tokio::task_local! {
    static CURRENT: Theme;
}

impl Theme {
    const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.name() == name)
    }

    fn from_headers(headers: &HeaderMap) -> Self {
        headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|h| h.to_str().ok())
            .flat_map(|h| h.split(';'))
            .filter_map(|pair| pair.trim().split_once('='))
            .find(|(name, _)| *name == COOKIE)
            .and_then(|(_, value)| Self::named(value))
            .unwrap_or_default()
    }

    /// The theme of the page being drawn for this request.
    pub(super) fn current() -> Self {
        CURRENT.try_with(|t| *t).unwrap_or_default()
    }

    /// The attribute on `<html>` that the stylesheet reads.
    pub(super) fn attribute(self) -> &'static str {
        match self {
            Self::System => "",
            Self::Light => " data-theme=light",
            Self::Dark => " data-theme=dark",
        }
    }

    /// The colour of the browser's own bars, matching the page behind them.
    pub(super) fn bars(self) -> &'static str {
        match self {
            Self::System => {
                "<meta name=theme-color content=\"#f5fbf5\" media=\"(prefers-color-scheme: light)\">\
                 <meta name=theme-color content=\"#0f1511\" media=\"(prefers-color-scheme: dark)\">"
            }
            Self::Light => "<meta name=theme-color content=\"#f5fbf5\">",
            Self::Dark => "<meta name=theme-color content=\"#0f1511\">",
        }
    }
}

/// Lets every page know the theme this device chose.
pub(crate) async fn remember(request: Request, next: Next) -> Response {
    // The offline page is kept on the device, where a later choice could not reach it.
    let theme = if request.uri().path() == install::OFFLINE {
        Theme::System
    } else {
        Theme::from_headers(request.headers())
    };
    CURRENT.scope(theme, next.run(request)).await
}

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new().route(ADDRESS, post(choose))
}

/// The choice, for the Settings page.
pub(super) fn setting(csrf: &str) -> String {
    let current = Theme::current();
    let options: String = Theme::ALL
        .iter()
        .map(|theme| {
            let chosen = *theme == current;
            format!(
                "<button name=theme value={} aria-pressed={chosen}>{}<span>{}</span></button>",
                theme.name(),
                if chosen { icons::CHECK } else { "" },
                theme.label(),
            )
        })
        .collect();
    kit::section(
        "Appearance",
        "",
        &format!(
            "<form method=post action=\"{ADDRESS}\"><input type=hidden name=csrf value=\"{}\">\
             <div class=segments role=group aria-label=Appearance>{options}</div></form>\
             <p class=block-note>System follows this device. Each device keeps its own choice.</p>",
            esc(csrf)
        ),
    )
}

async fn choose(State(state): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let (_, fields) = match checked(&state, &headers, &body).await {
        Ok(ok) => ok,
        Err(page) => return *page,
    };
    let Some(theme) = fields.get("theme").and_then(|name| Theme::named(name)) else {
        return failure(StatusCode::BAD_REQUEST, "Choose System, Light or Dark.");
    };
    let age = if theme == Theme::System { 0 } else { AGE };
    let cookie = format!(
        "{COOKIE}={}; Path=/ui; HttpOnly; SameSite=Lax; Max-Age={age}{}",
        theme.name(),
        if state.has_https() { "; Secure" } else { "" }
    );
    let mut response = Redirect::to("/ui/settings").into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&cookie).expect("plain cookie"),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_known_choice_is_read_from_the_cookie() {
        let read = |cookie: &'static str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::COOKIE, HeaderValue::from_static(cookie));
            Theme::from_headers(&headers)
        };
        assert_eq!(read("a=b; orbit_theme=dark"), Theme::Dark);
        assert_eq!(read("orbit_theme=light; a=b"), Theme::Light);
        assert_eq!(read("orbit_theme=\"><script>"), Theme::System);
        assert_eq!(read("other_orbit_theme=dark"), Theme::System);
        assert_eq!(Theme::from_headers(&HeaderMap::new()), Theme::System);
    }
}
