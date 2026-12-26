//! Settings: one list that says how each thing is set, and the notifications page.

use super::{
    kit::{self, Opens, Row},
    page::Script,
    shell::{Screen, Section},
    *,
};
use crate::tailscale::Status;
use std::collections::HashSet;

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/ui/settings", get(index))
        .route("/ui/settings/notifications", get(notifications))
}

/// AI apps with access now. `None` when that could not be read.
pub(super) async fn connected_apps(state: &AppState) -> Option<usize> {
    let grants = state.auth.grants().await.ok()?;
    let now = chrono::Utc::now();
    let apps: HashSet<_> = grants
        .iter()
        .filter(|g| g.is_active(now))
        .map(|g| g.client_id.as_str())
        .collect();
    Some(apps.len())
}

fn count(n: usize, one: &str, many: &str) -> String {
    match n {
        0 => "None yet".into(),
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    }
}

async fn index(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, session)) = signed_in(&state, &headers).await else {
        return to_login();
    };
    let row = |icon: &str, title: &str, support: &str, href: &str| {
        Row {
            icon,
            title,
            support,
            trailing: icons::ARROW_RIGHT,
            opens: Opens::Page(href),
        }
        .html()
    };
    let apps = connected_apps(&state).await.map_or("Could not check".into(), |n| {
        count(n, "app has access", "apps have access")
    });
    let phone = match state.mobile_status() {
        Status::Managed(_) => "On · private HTTPS over Tailscale",
        Status::Waiting(_) => "On · not connected",
        _ if state.has_https() => "On · set up outside Orbit",
        _ => "Off · this Mac only",
    };
    let password = match state.ui.preferences().await {
        Ok((Some(_), _)) => "Passkeys, password and signed-in browsers",
        _ => "Passkeys and signed-in browsers",
    };
    let search = match state.embeddings.as_deref().and_then(|e| e.selected()) {
        Some(space) if space.hosted => "By meaning · model on OpenRouter",
        Some(_) => "By meaning · model on this Mac",
        None => "Keywords only",
    };
    let backups = if state.writes.paused() {
        "Changes are paused while you move servers"
    } else {
        "Download a copy of everything"
    };
    let agents = kit::section(
        "Agents and apps",
        "",
        &kit::list(
            &[
                row(
                    icons::FOLDER,
                    "Agent folders",
                    &count(state.agents.folder_count(), "folder", "folders"),
                    "/ui/settings/projects",
                ),
                row(icons::CLIENTS, "Connected apps", &apps, "/ui/clients"),
                row(
                    icons::BELL,
                    "Notifications",
                    "Alerts on this device",
                    "/ui/settings/notifications",
                ),
            ]
            .concat(),
        ),
    );
    let access = kit::section(
        "Access",
        "",
        &kit::list(
            &[
                row(
                    icons::SECURITY,
                    "Security and devices",
                    password,
                    "/ui/settings/security",
                ),
                row(icons::PHONE, "Phone access", phone, first_run::PHONE),
            ]
            .concat(),
        ),
    );
    let memory = kit::section(
        "Memory",
        "",
        &kit::list(
            &[
                row(icons::EMBEDDINGS, "Memory search", search, "/ui/settings/embeddings"),
                row(icons::BACKUPS, "Backups", backups, "/ui/backups"),
            ]
            .concat(),
        ),
    );
    let body = format!(
        "<h1 class=sr-only>Settings</h1><div class=settings-list>{}{agents}{access}{memory}\
         <form method=post action=\"/ui/logout\"><input type=hidden name=csrf value=\"{}\">\
         <button class=secondary>{}<span>Sign out</span></button></form></div>",
        theme::setting(&session.csrf),
        esc(&session.csrf),
        icons::LOGOUT,
    );
    Screen::new(Section::Settings, "Settings").render(&state, &body).await
}

async fn notifications(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, session)) = signed_in(&state, &headers).await else {
        return to_login();
    };
    let body = format!(
        "<header class=page-head><div><h1>Notifications</h1>\
         <p class=block-note>Get an alert on this device when an agent needs approval, finishes, or stops unexpectedly.</p></div></header>\
         <section class=\"block card\" id=push-panel data-csrf=\"{}\">\
           <p id=push-status role=status>Checking this device…</p>\
           <div class=actions><button type=button id=push-toggle hidden>Turn on</button>\
           <button type=button id=push-test class=secondary hidden>Send test</button></div>\
           <p class=block-note>Alerts show the agent and status, never the request itself. They stay on after you sign out, until you turn them off here.</p>\
           <noscript>Turn on JavaScript to manage alerts.</noscript>\
         </section>",
        esc(&session.csrf)
    );
    Screen::setting("Notifications")
        .script(Script::Notifications)
        .render(&state, &body)
        .await
}
