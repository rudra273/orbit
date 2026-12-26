//! The consent page: the owner decides what a client may see, after signing in to Orbit.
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
pub fn page(
    v: &Validated,
    projects: &[(Uuid, String)],
    csrf: Option<&str>,
    error: Option<&str>,
    local: bool,
) -> Response {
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
    let profiles: String = [Profile::ReadOnly, Profile::CodingAgent]
        .into_iter()
        .filter_map(|p| {
            let scopes = p.scopes().intersect(&v.scopes);
            let reads = Profile::ReadOnly.scopes().intersect(&v.scopes);
            if scopes.is_empty() || (p == Profile::CodingAgent && scopes == reads) {
                return None;
            }
            let label = if p == Profile::ReadOnly {
                "Read-only"
            } else if reads.is_empty() {
                "Write"
            } else {
                "Read and write"
            };
            Some(format!(
                "<label class=radio-card><input type=radio name=profile required value=\"{}\"{}> \
                 <span><strong>{label}</strong><br><span class=muted style=\"font-size:.82rem\">{}</span></span></label>",
                p.as_str(),
                if p == Profile::ReadOnly { " checked" } else { "" },
                esc(&scopes.to_string()),
            ))
        })
        .collect();
    let project_boxes: String = if projects.is_empty() {
        "<p class=muted style=\"margin-bottom:.5rem\">No projects yet.</p>".into()
    } else {
        let items: String = projects
            .iter()
            .map(|(id, name)| {
                format!(
                    "<label><input type=checkbox name=project value=\"{id}\"> {}</label>",
                    esc(name)
                )
            })
            .collect();
        format!("<div class=form-stack style=\"gap:.45rem;margin-bottom:.75rem\">{items}</div>")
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
        "<div class=\"callout warn\">This client receives the result on this computer (a local app). Approve only if you just started connecting it.</div>"
    } else {
        ""
    };
    let warning = if r.client_id.starts_with("dcr-") {
        "<div class=\"callout warn\">This app supplied its own name. Verify the callback host and approve only a connection you started.</div>"
    } else {
        ""
    };
    let telemetry = if v.scopes.contains(orbit_auth::Scope::Activity) {
        "<label><input type=checkbox name=activity> Share measured agent status, CPU and RAM for allowed projects (read only)</label>"
    } else {
        ""
    };
    let controls = match csrf {
        None => {
            let recovery = if local {
                "<details style=\"margin-top:1rem;padding-top:.85rem;border-top:1px solid var(--border-subtle)\"><summary>Use owner key</summary>\
                 <div class=form-stack style=\"margin-top:.75rem\"><div class=field><label for=consent-key>Owner key</label>\
                 <input id=consent-key type=password name=owner_key autocomplete=off required></div>\
                 <button class=secondary name=decision value=login>Sign in to review permissions</button></div></details>"
            } else {
                ""
            };
            format!(
                "<p><a href='/ui/login?verify=1' target=_blank rel=noopener><strong>Sign in to Orbit</strong></a> in a new tab, then return here to review permissions.</p>\
                 <div class=actions><button form=resume class=btn-lg>Continue to permissions</button></div>{recovery}"
            )
        }
        Some(token) => format!(
            "<fieldset><legend>What it may do</legend><div class=radio-cards>{profiles}</div>{telemetry}</fieldset>\
             <fieldset><legend>What it may see</legend>{project_boxes}\
             <div class=form-stack style=\"gap:.55rem\">\
               <label><input type=checkbox name=all_projects> All projects, including future ones</label>\
               <label><input type=checkbox name=include_general checked> Memory that belongs to no project (preferences, people, general notes)</label>\
             </div>\
             <div class=consent-row>\
               <div class=field><label for=consent-ceiling>Up to sensitivity</label><select id=consent-ceiling name=ceiling>{ceilings}</select></div>\
               <div class=field><label for=consent-days>Valid for (days)</label><input id=consent-days type=number name=days value=90 min=1 max=365></div>\
             </div></fieldset>\
             <input type=hidden name=csrf value=\"{}\">\
             <div class=actions><button class=btn-lg name=decision value=approve>Allow access</button>\
             <button class=\"secondary btn-lg\" name=decision value=deny formnovalidate>Deny</button></div>",
            esc(token)
        ),
    };
    let resume = if csrf.is_none() {
        format!("<form id=resume method=get action='/ui/oauth/authorize'>{hidden}</form>")
    } else {
        String::new()
    };
    let body = format!(
        "<main class=standalone>\
           <div class=standalone-head>{BRAND}<span class=pill>OAuth authorization</span></div>\
           <header class=page-head><div class=page-head-main><p class=eyebrow>Client authorization</p>\
           <h1>Connect {name} to Orbit?</h1>\
           <p class=lede>Review the client identity and choose which tools and memories it may access.</p></div></header>\
           <section class=panel>{error}\
             <div class=consent-identity>\
               <div><strong>{name}</strong><br><span class=\"muted mono\" style=\"font-size:.8rem\">{id}</span></div>\
               <div><span class=muted style=\"font-size:.78rem\">Callback host</span><br><code>{host}</code></div>\
             </div>\
             {local_warning}{warning}\
             <form method=post action=\"/ui/oauth/authorize\">{hidden}{controls}</form>{resume}\
           </section>\
         </main>",
        name = esc(&v.client.client_name),
        id = esc(&v.client.client_id),
        host = esc(&localhost),
        error = error
            .map(|e| format!("<div class=\"callout danger\">{}</div>", esc(e)))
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
            "<main class=standalone><div class=standalone-head>{BRAND}</div>\
             <div class=panel><h1>This connection request is not valid</h1>\
             <div class=\"callout danger\">{}</div></div></main>",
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
