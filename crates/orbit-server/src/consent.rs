//! The consent page: the owner decides what a client may see, with the owner key.
//!
//! Plain server-rendered HTML with no scripts, every value escaped, and headers that forbid
//! framing (clickjacking) and caching. It shows the redirect URI's host, as the MCP
//! specification requires. It shares its layout and headers with the owner's UI
//! ([`crate::ui`]); the form fields it posts are the interface (see `oauth::decide`).

use crate::{
    oauth::Validated,
    ui::page::{BRAND, esc, html, html_with_callback},
};
use axum::{http::StatusCode, response::Response};
use orbit_auth::{Client, Profile};
use orbit_core::Sensitivity;
use uuid::Uuid;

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
        "<main class=standalone>{BRAND}<header class=page-head><p class=eyebrow>Client authorization</p>\
         <h1>Connect {name} to Orbit?</h1><p class=lede>Choose which tools and memories this client can access.</p></header>\
         <section class=panel>{error}\
         <p><b>{name}</b> <span class=muted>({id})</span><br>Callback <code>{host}</code></p>{local_warning}\
         <form method=post action=\"/oauth/authorize\">{hidden}\
         <fieldset><legend>What it may do</legend>{profiles}</fieldset>\
         <fieldset><legend>What it may see</legend>{project_boxes}\
         <label><input type=checkbox name=all_projects> All projects, including future ones</label><br>\
         <label><input type=checkbox name=include_general checked> Memory that belongs to no project \
         (preferences, people, general notes)</label><br>\
         <label>Up to sensitivity <select name=ceiling>{ceilings}</select></label><br>\
         <label>For <input type=number name=days value=90 min=1 max=365> days</label></fieldset>\
         <p><label>Owner key <input type=password name=owner_key autocomplete=current-password required></label></p>\
         <div class=actions><button name=decision value=approve>Allow access</button>\
         <button name=decision value=deny formnovalidate>Deny</button></div></form></section></main>",
        name = esc(&v.client.client_name),
        id = esc(&v.client.client_id),
        host = esc(&localhost),
        error = error
            .map(|e| format!("<p class=warn>{}</p>", esc(e)))
            .unwrap_or_default(),
    );
    // Chromium applies form-action to the redirect after the same-origin POST.
    let callback = reqwest::Url::parse(&r.redirect_uri).ok();
    html_with_callback(StatusCode::OK, "Connect to Orbit", &body, callback.as_ref())
}

/// A request that cannot go back to the client.
pub fn error_page(message: &str) -> Response {
    html(
        StatusCode::BAD_REQUEST,
        "Orbit: cannot connect",
        &format!(
            "<main class=standalone>{BRAND}<div class=panel><h1>This connection request is not valid</h1><p>{}</p></div></main>",
            esc(message)
        ),
    )
}

#[cfg(test)]
mod tests {
    use crate::ui::page::esc;

    #[test]
    fn escapes_markup() {
        assert_eq!(
            esc("<a href=\"x\">'&'</a>"),
            "&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;"
        );
    }
}
