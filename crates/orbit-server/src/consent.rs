//! The consent page: the owner decides what a client may see, after signing in to Orbit.
//!
//! Plain server-rendered HTML with no scripts, every value escaped, and headers that forbid
//! framing (clickjacking) and caching. It shows the redirect URI's host, as the MCP
//! specification requires. It shares its layout and headers with the owner's UI
//! ([`crate::ui`]); the form fields it posts are the interface (see `oauth::decide`).

use crate::{
    oauth::Validated,
    ui::page::{Document, brand, esc, html},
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
            let about = if p == Profile::ReadOnly {
                "Looks things up in your memory. Changes nothing."
            } else {
                "Also saves and corrects memories for you."
            };
            Some(format!(
                "<label class=choice><input type=radio name=profile required value=\"{}\"{}> \
                 <span><b>{label}</b><small>{about}</small></span></label>",
                p.as_str(),
                if p == Profile::ReadOnly { " checked" } else { "" },
            ))
        })
        .collect();
    let exact: String = [Profile::ReadOnly, Profile::CodingAgent]
        .into_iter()
        .filter(|p| profiles.contains(&format!("value=\"{}\"", p.as_str())))
        .map(|p| {
            let name = if p == Profile::ReadOnly {
                "Read-only"
            } else {
                "With writing"
            };
            format!(
                "{name}: <code>{}</code><br>",
                esc(&p.scopes().intersect(&v.scopes).to_string())
            )
        })
        .collect();
    let project_boxes: String = if projects.is_empty() {
        "<p class=block-note>No projects yet.</p>".into()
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
        format!("<div class=checks>{items}</div>")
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
            "<option value=\"{}\"{}>{}</option>",
            s.as_str(),
            if s == Sensitivity::Work { " selected" } else { "" },
            match s {
                Sensitivity::Public => "Public only",
                Sensitivity::Work => "Up to work",
                Sensitivity::Personal => "Up to personal",
                _ => "Everything, including sensitive",
            }
        )
    })
    .collect();
    let localhost = Client::redirect_host(&r.redirect_uri);
    let local_warning = if matches!(localhost.as_str(), "localhost" | "127.0.0.1" | "[::1]") {
        "<div class=\"callout warn\">This is an app on this computer. Allow it only if you just started connecting it.</div>"
    } else {
        ""
    };
    let warning = if r.client_id.starts_with("dcr-") {
        "<div class=\"callout warn\">This app chose its own name, so the name proves nothing. Check the address below and allow only a connection you started.</div>"
    } else {
        ""
    };
    let telemetry = if v.scopes.contains(orbit_auth::Scope::Activity) {
        "<label><input type=checkbox name=activity> Show it what agents are doing in the allowed projects, with their CPU and RAM use (read only)</label>"
    } else {
        ""
    };
    let exact = if telemetry.is_empty() {
        exact
    } else {
        format!("{exact}Agent activity: <code>{}</code>", orbit_auth::Scope::Activity)
    };
    let controls = match csrf {
        None => {
            let recovery = if local {
                "<details><summary>Use the owner key instead</summary>\
                 <div class=form-stack><div class=field><label for=consent-key>Owner key</label>\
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
            "<fieldset><legend>What it may do</legend>{profiles}{telemetry}\
               <details><summary>Exact permissions</summary><p class=block-note>{exact}</p></details></fieldset>\
             <fieldset><legend>What it may see</legend>{project_boxes}\
             <div class=checks>\
               <label><input type=checkbox name=all_projects> All projects, including future ones</label>\
               <label><input type=checkbox name=include_general checked> Memories outside any project, like preferences and people</label>\
             </div>\
             <div class=field-grid>\
               <div class=field><label for=consent-ceiling>How private</label><select id=consent-ceiling name=ceiling>{ceilings}</select></div>\
               <div class=field><label for=consent-days>Days until it expires</label><input id=consent-days type=number name=days value=90 min=1 max=365></div>\
             </div></fieldset>\
             <input type=hidden name=csrf value=\"{}\">\
             <div class=sheet-actions><button class=secondary name=decision value=deny formnovalidate>Deny</button>\
             <button name=decision value=approve>Allow access</button></div>",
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
           <div class=standalone-head>{brand}</div>\
           <h1>Connect {name} to Orbit?</h1>\
           <p>Choose what it may do and which memories it may see.</p>{error}\
             <dl class=\"card ask-facts\"><div><dt>App</dt><dd>{name}<br><code>{id}</code></dd></div>\
               <div><dt>Sends to</dt><dd><code>{host}</code></dd></div></dl>\
             {local_warning}{warning}\
             <form method=post action=\"/ui/oauth/authorize\">{hidden}{controls}</form>{resume}\
         </main>",
        brand = brand(),
        name = esc(&v.client.client_name),
        id = esc(&v.client.client_id),
        host = esc(&localhost),
        error = error
            .map(|e| format!("<div class=\"callout danger\">{}</div>", esc(e)))
            .unwrap_or_default(),
    );
    // Chromium applies form-action to the redirect after the same-origin POST.
    let callback = reqwest::Url::parse(&r.redirect_uri).ok();
    Document::new(StatusCode::OK, "Connect to Orbit")
        .callback(callback.as_ref())
        .render(&body)
}

/// A request that cannot go back to the client.
pub fn error_page(message: &str) -> Response {
    html(
        StatusCode::BAD_REQUEST,
        "Orbit: cannot connect",
        &format!(
            "<main class=standalone><div class=standalone-head>{brand}</div>\
             <h1>This connection request is not valid</h1>\
             <div class=\"callout danger\">{}</div></main>",
            esc(message),
            brand = brand(),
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
