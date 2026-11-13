//! The consent page: the owner decides what a client may see, with the owner key.
//!
//! Plain server-rendered HTML with no scripts, every value escaped, and headers that forbid
//! framing (clickjacking) and caching. It shows the redirect URI's host, as the MCP
//! specification requires. The minimal UI will replace it; the form fields it posts are the
//! interface (see `oauth::decide`).

use crate::oauth::Validated;
use axum::{
    http::{HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Response},
};
use orbit_auth::{Client, Profile};
use orbit_core::Sensitivity;
use uuid::Uuid;

const STYLE: &str = "body{font:15px/1.5 system-ui,sans-serif;max-width:40rem;margin:2rem auto;padding:0 1rem;\
color:#1d1d1f;background:#fff}h1{font-size:1.4rem}fieldset{border:1px solid #ccc;border-radius:6px;margin:1rem 0}\
.warn{color:#a40000}.muted{color:#666}code{background:#f3f3f3;padding:0 .25rem}button{padding:.4rem 1rem;margin-right:.5rem}\
@media(prefers-color-scheme:dark){body{background:#1c1c1e;color:#eee}code{background:#333}.muted{color:#aaa}}";

/// The page asking the owner to approve `v`.
pub fn page(v: &Validated, projects: &[(Uuid, String)], error: Option<&str>) -> Response {
    let r = &v.request;
    let hidden: String = [
        ("response_type", Some(r.response_type.as_str())),
        ("client_id", Some(r.client_id.as_str())),
        ("redirect_uri", Some(r.redirect_uri.as_str())),
        ("code_challenge", Some(r.code_challenge.as_str())),
        ("code_challenge_method", Some(r.code_challenge_method.as_str())),
        ("state", r.state.as_deref()),
        ("scope", r.scope.as_deref()),
        ("resource", r.resource.as_deref()),
    ]
    .into_iter()
    .filter_map(|(k, v)| v.map(|v| format!("<input type=hidden name=\"{k}\" value=\"{}\">", esc(v))))
    .collect();
    let profiles: String = Profile::ALL
        .into_iter()
        .map(|p| {
            format!(
                "<label><input type=radio name=profile value=\"{}\"{}> {} <span class=muted>({})</span></label><br>",
                p.as_str(),
                if p == Profile::CodingAgent { " checked" } else { "" },
                p.title(),
                esc(&p.scopes().to_string()),
            )
        })
        .collect();
    let project_boxes: String = if projects.is_empty() {
        "<p class=muted>No projects yet.</p>".into()
    } else {
        projects
            .iter()
            .map(|(id, name)| {
                format!(
                    "<label><input type=checkbox name=project value=\"{id}\"> {}</label><br>",
                    esc(name)
                )
            })
            .collect()
    };
    let ceilings: String = [
        Sensitivity::Public,
        Sensitivity::Work,
        Sensitivity::Personal,
        Sensitivity::Sensitive,
    ]
    .into_iter()
    .map(|s| {
        format!(
            "<option value=\"{0}\"{1}>{0}</option>",
            s.as_str(),
            if s == Sensitivity::Work { " selected" } else { "" }
        )
    })
    .collect();
    let localhost = Client::redirect_host(&r.redirect_uri);
    let local_warning = if matches!(localhost.as_str(), "localhost" | "127.0.0.1" | "[::1]") {
        "<p class=warn>This client receives the result on this computer (a local app). Approve only if you just \
         started connecting it.</p>"
    } else {
        ""
    };
    let body = format!(
        "<h1>Connect {name} to Orbit?</h1>\
         {error}\
         <p><b>{name}</b> <span class=muted>({id})</span> asks to use your memory.<br>\
         It will be sent back to <code>{host}</code>.</p>{local_warning}\
         <form method=post action=\"/oauth/authorize\">{hidden}\
         <fieldset><legend>What it may do</legend>{profiles}</fieldset>\
         <fieldset><legend>What it may see</legend>{project_boxes}\
         <label><input type=checkbox name=all_projects> All projects, including future ones</label><br>\
         <label><input type=checkbox name=include_general checked> Memory that belongs to no project \
         (preferences, people, general notes)</label><br>\
         <label>Up to sensitivity <select name=ceiling>{ceilings}</select></label><br>\
         <label>For <input type=number name=days value=90 min=1 max=365> days</label></fieldset>\
         <p><label>Owner key <input type=password name=owner_key autocomplete=current-password required></label></p>\
         <button name=decision value=approve>Allow</button><button name=decision value=deny formnovalidate>Deny</button>\
         </form>",
        name = esc(&v.client.client_name),
        id = esc(&v.client.client_id),
        host = esc(&localhost),
        error = error
            .map(|e| format!("<p class=warn>{}</p>", esc(e)))
            .unwrap_or_default(),
    );
    html(StatusCode::OK, "Connect to Orbit", &body)
}

/// A request that cannot go back to the client.
pub fn error_page(message: &str) -> Response {
    html(
        StatusCode::BAD_REQUEST,
        "Orbit: cannot connect",
        &format!("<h1>This connection request is not valid</h1><p>{}</p>", esc(message)),
    )
}

fn html(status: StatusCode, title: &str, body: &str) -> Response {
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
            "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'",
        ),
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
    ] {
        h.insert(name, HeaderValue::from_static(value));
    }
    response
}

/// HTML-escapes text for element content and quoted attributes.
fn esc(s: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::esc;

    #[test]
    fn escapes_markup() {
        assert_eq!(
            esc("<a href=\"x\">'&'</a>"),
            "&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;"
        );
    }
}
