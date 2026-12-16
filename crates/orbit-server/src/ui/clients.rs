//! Owner onboarding and grant management. Only a loopback deployment with an
//! explicitly configured local Orbit CLI can update client files.

use super::{
    checked, components::system_subnav, esc, failure, internal, render_layout, render_workspace, signed_in, to_login,
};
use crate::AppState;
use axum::{
    Extension, Router,
    extract::{ConnectInfo, Path, RawForm, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use orbit_auth::{Grant, store::Connection};
use orbit_auth::{Profile, grant::parse_grant_id};
use std::{
    env,
    net::SocketAddr,
    path::{Path as FsPath, PathBuf},
    process::Stdio,
    sync::Arc,
};
use tokio::{process::Command, sync::Mutex};

const CLIENTS: [(&str, &str, bool); 9] = [
    ("claude-code", "Claude Code", true),
    ("codex", "Codex", true),
    ("claude-desktop", "Claude Desktop", false),
    ("cursor", "Cursor", false),
    ("gemini-cli", "Gemini CLI", false),
    ("antigravity", "Antigravity", false),
    ("open-code", "OpenCode", false),
    ("vs-code", "VS Code", false),
    ("copilot-cli", "Copilot CLI", false),
];

const TITLE: &str = "Connected clients · Orbit";
const PATH: &str = "/ui/clients";

type Peer = Option<Extension<ConnectInfo<SocketAddr>>>;

pub struct LocalSetup {
    bin: PathBuf,
    authority: String,
    lock: Mutex<()>,
}

impl LocalSetup {
    pub fn from_env(issuer: &str, listener: SocketAddr) -> Option<Self> {
        let bin = env::var_os("ORBIT_SETUP_BIN")?;
        Self::for_listener(FsPath::new(&bin), issuer, listener)
    }

    fn for_listener(bin: &FsPath, issuer: &str, listener: SocketAddr) -> Option<Self> {
        let url = reqwest::Url::parse(issuer).ok()?;
        if !bin.is_absolute()
            || !listener.ip().is_loopback()
            || url.scheme() != "http"
            || !matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
            || url.port_or_known_default() != Some(listener.port())
        {
            return None;
        }
        let bin = bin.canonicalize().ok()?;
        if !bin.is_file() {
            return None;
        }
        Some(Self {
            bin,
            authority: issuer.strip_prefix("http://")?.to_owned(),
            lock: Mutex::new(()),
        })
    }

    fn is_local_request(&self, peer: Peer, headers: &HeaderMap) -> bool {
        peer.is_some_and(|Extension(ConnectInfo(addr))| addr.ip().is_loopback())
            && super::security::local(headers)
            && headers.get(header::HOST).and_then(|host| host.to_str().ok()) == Some(&self.authority)
    }

    async fn run(
        &self,
        state: &AppState,
        selection: &[&str],
        flags: &[&str],
        apply: bool,
    ) -> std::io::Result<std::process::Output> {
        let _lock = self.lock.lock().await;
        let mut command = Command::new(&self.bin);
        command.args(["setup", "--url", &format!("http://{}", self.authority)]);
        for id in selection {
            command.args(["--client", id]);
        }
        command.args(flags);
        if apply {
            command.arg("--yes").env("ORBIT_TOKEN", &state.owner_key);
        } else {
            command.arg("--dry-run").env_remove("ORBIT_TOKEN");
        }
        command.stdin(Stdio::null()).output().await
    }
}

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route(PATH, get(index))
        .route("/ui/clients/setup", post(setup))
        .route("/ui/clients/grants/{id}/direct", post(direct))
        .route("/ui/clients/grants/{id}/permissions", post(permissions))
        .route("/ui/clients/grants/{id}/revoke", post(revoke))
}

fn supported(id: &str) -> bool {
    id != "claude-desktop" || cfg!(any(target_os = "macos", target_os = "windows"))
}

async fn index(State(state): State<Arc<AppState>>, peer: Peer, headers: HeaderMap) -> Response {
    let Some((_, session)) = signed_in(&state, &headers).await else {
        return to_login();
    };
    let local = state
        .ui_setup
        .as_ref()
        .is_some_and(|setup| setup.is_local_request(peer, &headers));
    let options: String = CLIENTS
        .iter()
        .filter(|(id, _, _)| !local || supported(id))
        .map(|(id, label, oauth)| {
            let auth = if matches!(*id, "antigravity" | "claude-code") {
                "Browser or token"
            } else if *oauth {
                "Browser OAuth"
            } else {
                "Scoped token"
            };
            format!(
                "<label class=client-choice><input type=checkbox name=client value=\"{id}\">\
                 <span><b>{label}</b><small>{auth}</small></span></label>"
            )
        })
        .collect();
    let grants = match state.auth.grants().await {
        Ok(grants) => grants,
        Err(error) => return internal(error),
    };
    let clients = match state.auth.clients().await {
        Ok(clients) => clients,
        Err(error) => return internal(error),
    };
    let csrf = esc(&session.csrf);
    let connections = match state.auth.connections().await {
        Ok(rows) => rows,
        Err(error) => return internal(error),
    };
    // Do not merge untrusted apps just because their display names match.
    let mut groups = std::collections::BTreeMap::<&str, Vec<_>>::new();
    for connection in &connections {
        let Some(grant) = grants.iter().find(|g| g.grant_id == connection.grant_id) else {
            continue;
        };
        let key = match grant.client_id.as_str() {
            "https://antigravity.google/oauth/client-metadata.json" => "orbit-setup-antigravity",
            id => id,
        };
        groups.entry(key).or_default().push((grant, connection));
    }
    let mut active = String::new();
    for sessions in groups.into_values() {
        let (first, _) = sessions[0];
        let label = clients
            .iter()
            .find(|c| c.client_id == first.client_id)
            .map_or(first.client_id.as_str(), |c| c.client_name.as_str());
        let label = esc(label);
        let count = sessions.len();
        if count == 1 {
            active.push_str(&format!("<section class=client-group><h3>{label}</h3>"));
        } else {
            let connected = sessions.iter().filter(|(_, c)| c.connected).count();
            let latest = sessions
                .iter()
                .map(|(_, c)| c.last_activity)
                .max()
                .expect("nonempty group");
            active.push_str(&format!(
                "<details class=client-group><summary><b>{label}</b> · {count} sessions · {connected} connected \
                 · Last activity {}</summary>",
                latest.format("%d %b %Y, %H:%M UTC")
            ));
        }
        for (grant, connection) in sessions {
            active.push_str(&session_row(grant, connection, &label, &csrf));
            if grant.client_id == "orbit-setup-claude-code"
                && !connection.direct
                && let Some(setup) = &state.ui_setup
            {
                if local {
                    active.push_str(&format!(
                        "<div class=callout style=\"flex-direction:column;gap:.55rem;margin-top:.5rem\">\
                         <span>Use these permissions directly in Claude Code on this Mac. Orbit saves a scoped credential in <code>~/.claude.json</code> in place of browser sign-in.</span>\
                         <form method=post action='/ui/clients/grants/{}/direct'><input type=hidden name=csrf value='{}'>\
                         <button class=btn-sm>Connect Claude Code directly</button></form></div>",
                        grant.public_id(),
                        csrf
                    ));
                } else {
                    active.push_str(&format!(
                        "<p><a class=\"button secondary btn-sm\" href='http://{}/ui/clients'>Connect Claude Code on this Mac</a></p>",
                        esc(&setup.authority)
                    ));
                }
            }
        }
        active.push_str(if count == 1 { "</section>" } else { "</details>" });
    }
    let grants = if active.is_empty() {
        "<p class=empty>No active client grants.</p>"
    } else {
        &active
    };
    let endpoint = esc(&state.endpoint(&headers).resource);
    let instructions = if local {
        "Pick the AI clients you use on this computer. You’ll review their configuration paths before Orbit writes them."
    } else {
        "Pick the AI clients you want to connect. Orbit will prepare a setup command to run on their computer."
    };
    render_layout(
        &state,
        TITLE,
        &session,
        &format!(
            "{}<header class=page-head><div class=page-head-main><p class=eyebrow>System</p><h1>Connected clients</h1>\
             <p class=lede>Manage MCP client grants, write permissions, and one-click setup.</p></div></header>\
             <section class=panel>\
               <div class=panel-head><div><h2>Active grants</h2>\
               <p class=panel-sub>Connected means the session has a valid or renewable token. Permission changes apply on the next request.</p></div></div>\
               {grants}\
             </section>\
             <section class=panel>\
               <div class=panel-head><div><h2>Connect AI clients</h2><p class=panel-sub>{instructions}</p></div></div>\
               <form class=client-setup-form method=post action=\"/ui/clients/setup\"><input type=hidden name=csrf value=\"{csrf}\">\
                 <div class=client-grid>{options}</div>\
                 <div class=client-conditional-grid>\
                   <div class=\"field opt-claude\"><label for=claude-mode>Claude Code sign-in</label>\
                     <select id=claude-mode name=claude><option value=browser>Browser OAuth</option><option value=direct>Direct access · select Claude Code alone</option></select></div>\
                   <div class=\"field opt-antigravity\"><label for=ag-mode>Antigravity sign-in</label>\
                     <select id=ag-mode name=antigravity><option value=browser>Browser OAuth</option><option value=token>Scoped token</option></select></div>\
                 </div>\
                 <fieldset><legend>Scoped tokens</legend>\
                   <div class=form-stack>\
                     <div class=field><label for=token-profile>New token permissions</label>\
                       <select id=token-profile name=profile><option value=read-only>Read-only</option><option value=coding-agent>Read and write</option></select>\
                       <span class=field-hint>New tokens cover general memory up to work sensitivity. Use Active grants above to change existing permissions.</span></div>\
                     <label><input type=checkbox name=replace value=yes> Replace saved tokens for selected token clients after revocation</label>\
                   </div>\
                 </fieldset>\
                 <div class=actions><button name=action value=preview>Review setup</button></div>\
               </form>\
             </section>\
             <section class=panel>\
               <h2>Manual MCP / Browser authorization</h2>\
               <p>Add <code>{endpoint}</code> as an MCP server in any OAuth-compatible app, then select Authenticate and review the requested scopes in Orbit.</p>\
               <p class=muted style=\"font-size:.84rem\">For Antigravity, select Browser OAuth above to configure it automatically on this computer.</p>\
             </section>",
            system_subnav("clients"),
        ),
    )
    .await
}

fn session_row(grant: &Grant, connection: &Connection, label: &str, csrf: &str) -> String {
    let access = match &grant.projects {
        None => "All projects".into(),
        Some(ids) if ids.is_empty() => "No projects".into(),
        Some(ids) => format!("{} selected projects", ids.len()),
    };
    let id = grant.public_id();
    let read = Profile::ReadOnly.scopes();
    let writes = grant.scopes != grant.scopes.intersect(&read);
    let mode = if writes { "Write enabled" } else { "Read-only" };
    let mode_cls = if writes { "tag warn" } else { "tag" };
    let auth = if connection.direct && grant.client_id == "orbit-setup-claude-code" {
        "Direct access"
    } else if grant.requested_scopes.is_some() || (!connection.direct && grant.client_id == "orbit-setup-claude-code") {
        "Browser OAuth"
    } else {
        "Scoped token"
    };
    let (target, action) = if writes {
        ("read_only", "Make read-only")
    } else {
        ("coding_agent", "Enable writes")
    };
    let change = if !connection.connected {
        String::new()
    } else if grant.requested_scopes.as_ref().is_some_and(|limit| {
        let reads = limit.intersect(&read);
        if writes { reads.is_empty() } else { reads == *limit }
    }) {
        "<span class=muted style=\"font-size:.82rem\">Reconnect in the app to request different scopes.</span>"
            .to_owned()
    } else {
        format!(
            "<form method=post action=\"/ui/clients/grants/{id}/permissions\">\
             <input type=hidden name=csrf value=\"{csrf}\">\
             <button class=\"secondary btn-sm\" name=profile value=\"{target}\">{action}</button></form>"
        )
    };
    let (status, status_cls) = if connection.connected {
        ("Connected", "tag ok")
    } else {
        ("Reconnect required", "tag warn")
    };
    let suffix = &id[id.len() - 6..];
    let activity = connection.last_activity.format("%d %b %Y, %H:%M UTC");
    let source = if connection.last_request == Some(connection.last_activity) {
        "MCP request"
    } else {
        "token issued"
    };
    format!(
        "<div class=grant-row><div>\
           <div class=belief-meta style=\"margin-bottom:.35rem\">\
             <span class=\"{status_cls}\"><span class=tag-dot aria-hidden=true></span>{status}</span>\
             <span class=\"{mode_cls}\">{mode}</span>\
             <span class=tag>{auth}</span>\
             <code>…{suffix}</code>\
           </div>\
           <p>Last activity <span class=num>{activity}</span> ({source})</p>\
           <p class=muted>{access} · {} · max sensitivity {} · through <span class=num>{}</span></p>\
           <details style=\"margin-top:.35rem\"><summary>Grant details</summary>\
             <p class=muted style=\"margin-top:.4rem\"><code>{}</code> · <code>{id}</code></p>\
             <p class=muted>{}</p></details>\
         </div>\
         <div class=actions>{change}\
           <form method=post action=\"/ui/clients/grants/{id}/revoke\"><input type=hidden name=csrf value=\"{csrf}\">\
           <button class=\"btn-danger-soft btn-sm\" aria-label=\"Revoke {label} session {suffix}\">Revoke</button></form>\
         </div></div>",
        if grant.include_general {
            "General memory included"
        } else {
            "General memory excluded"
        },
        grant.ceiling.as_str(),
        grant.expires_at.date_naive(),
        esc(&grant.client_id),
        grant.scopes,
    )
}

fn same_origin(headers: &HeaderMap, issuer: &str) -> bool {
    match headers.get(header::ORIGIN).and_then(|value| value.to_str().ok()) {
        Some(origin) if origin != "null" => origin == issuer,
        _ => headers
            .get("sec-fetch-site")
            .is_some_and(|value| value == "same-origin"),
    }
}

async fn setup_result(
    state: &AppState,
    status: StatusCode,
    session: &super::Session,
    heading: &str,
    content: &str,
) -> Response {
    render_workspace(
        state,
        status,
        TITLE,
        session,
        &format!(
            "{}<header class=page-head><div class=page-head-main><p class=eyebrow>Connected clients</p><h1>{heading}</h1></div></header>\
             <section class=panel>{content}</section>\
             <a class=\"button secondary\" href=\"{PATH}\">Back to connected clients</a>",
            system_subnav("clients")
        ),
    )
    .await
}

fn terminal_setup(issuer: &str, selection: &[&str], extra: &[&str]) -> String {
    // The options are fixed client names and an origin validated at server startup.
    let flags = selection.iter().map(|id| format!(" --client {id}")).collect::<String>();
    let flags = extra.iter().fold(flags, |s, arg| format!("{s} {arg}"));
    format!("orbit setup --url '{}'{flags}", issuer.replace('\'', "'\\''"))
}

async fn setup(State(state): State<Arc<AppState>>, peer: Peer, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let (session, fields) = match checked(&state, &headers, &body).await {
        Ok(checked) => checked,
        Err(response) => return *response,
    };
    let selected: Vec<_> = form_urlencoded::parse(&body)
        .filter(|(key, _)| key == "client")
        .map(|(_, value)| value)
        .collect();
    if selected.is_empty()
        || selected
            .iter()
            .any(|id| !CLIENTS.iter().any(|(allowed, _, _)| id == *allowed))
    {
        return setup_result(
            &state,
            StatusCode::BAD_REQUEST,
            &session,
            "Choose your clients",
            "<p>Select at least one supported AI client.</p>",
        )
        .await;
    }
    let selection: Vec<_> = CLIENTS
        .iter()
        .filter(|(id, _, _)| selected.iter().any(|value| value == *id))
        .map(|(id, _, _)| *id)
        .collect();
    let Some(action @ ("preview" | "apply")) = fields.get("action").map(String::as_str) else {
        return failure(StatusCode::BAD_REQUEST, "Invalid setup action.");
    };
    let mut flags = Vec::new();
    let direct_claude = selection.contains(&"claude-code") && fields.get("claude").is_some_and(|v| v == "direct");
    if direct_claude {
        if selection.len() != 1 {
            return failure(StatusCode::BAD_REQUEST, "Select only Claude Code for direct setup.");
        }
        let grants = match state.auth.grants().await {
            Ok(v) => v,
            Err(e) => return internal(e),
        };
        if grants
            .iter()
            .any(|g| g.client_id == "orbit-setup-claude-code" && g.is_active(chrono::Utc::now()))
        {
            return setup_result(
                &state,
                StatusCode::CONFLICT,
                &session,
                "Claude Code already has access",
                "<p>Use the existing Claude Code grant in Active grants to connect directly or change permissions.</p>",
            )
            .await;
        }
        flags.push("--static-token");
    }
    let browser = selection.contains(&"antigravity") && fields.get("antigravity").is_some_and(|v| v == "browser");
    if browser {
        flags.push("--antigravity-oauth");
    }
    let write = match fields.get("profile").map(String::as_str) {
        Some("coding-agent") => true,
        None | Some("read-only") => false,
        _ => return failure(StatusCode::BAD_REQUEST, "Unknown permission profile."),
    };
    if write {
        flags.extend(["--profile", "coding-agent"]);
    }
    let replace = direct_claude || fields.get("replace").is_some_and(|v| v == "yes");
    if replace {
        flags.push("--replace-static");
    }
    let apply = action == "apply";
    let local = state
        .ui_setup
        .as_ref()
        .filter(|setup| setup.is_local_request(peer, &headers));
    let Some(local) = local else {
        if apply {
            return failure(
                StatusCode::FORBIDDEN,
                "Automatic setup is available only on the local Orbit instance.",
            );
        }
        return setup_result(
            &state,
            StatusCode::OK,
            &session,
            "Set up on your computer",
            &format!(
                "<p>Run this command on the computer running your AI clients. Set <code>ORBIT_TOKEN</code> there before applying setup.</p><pre>{}</pre>",
                esc(&terminal_setup(&state.endpoint(&headers).issuer, &selection, &flags)),
            ),
        )
        .await;
    };
    if !session.fresh {
        return super::security::verify();
    }
    if !same_origin(&headers, &state.endpoint(&headers).issuer) {
        return failure(
            StatusCode::FORBIDDEN,
            "Open setup directly in the local Orbit workspace.",
        );
    }
    if selection.iter().any(|id| !supported(id)) {
        return failure(
            StatusCode::BAD_REQUEST,
            "One of these clients is unavailable on this platform.",
        );
    }

    let output = match local.run(&state, &selection, &flags, apply).await {
        Ok(output) => output,
        Err(error) => return internal(error),
    };
    let stdout = esc(&String::from_utf8_lossy(&output.stdout));
    if !output.status.success() {
        return setup_result(
            &state,
            StatusCode::UNPROCESSABLE_ENTITY,
            &session,
            "Setup needs attention",
            &format!("<pre>{stdout}{}</pre>", esc(&String::from_utf8_lossy(&output.stderr))),
        )
        .await;
    }
    if apply {
        let oauth = if !direct_claude
            && (browser || CLIENTS.iter().any(|(id, _, oauth)| *oauth && selection.contains(id)))
        {
            " Choose Authenticate in the app’s MCP settings and approve access in Orbit. If you switched from a token, revoke the old token grant in Active grants."
        } else {
            ""
        };
        return setup_result(
            &state,
            StatusCode::OK,
            &session,
            "Client setup saved",
            &format!(
                "<p>Restart the selected clients.{oauth}</p>\
                 <details><summary>Setup details</summary><pre>{stdout}</pre></details>"
            ),
        )
        .await;
    }
    let mut hidden = selection
        .iter()
        .map(|id| format!("<input type=hidden name=client value=\"{id}\">"))
        .collect::<String>();
    if direct_claude {
        hidden.push_str("<input type=hidden name=claude value=direct>");
    }
    if browser {
        hidden.push_str("<input type=hidden name=antigravity value=browser>");
    }
    if write {
        hidden.push_str("<input type=hidden name=profile value=coding-agent>");
    }
    if replace {
        hidden.push_str("<input type=hidden name=replace value=yes>");
    }
    setup_result(
        &state,
        StatusCode::OK,
        &session,
        "Review client setup",
        &format!(
            "<p>Orbit will update the listed configuration files with the access shown below.</p><pre>{stdout}</pre>\
             <form method=post action=\"/ui/clients/setup\">{hidden}<input type=hidden name=csrf value=\"{}\">\
             <div class=actions><button name=action value=apply>Apply setup</button></div></form>",
            esc(&session.csrf),
        ),
    )
    .await
}

async fn direct(
    State(state): State<Arc<AppState>>,
    peer: Peer,
    headers: HeaderMap,
    Path(raw): Path<String>,
    RawForm(body): RawForm,
) -> Response {
    let (session, _) = match checked(&state, &headers, &body).await {
        Ok(v) => v,
        Err(r) => return *r,
    };
    if !session.fresh {
        return super::security::verify();
    }
    let endpoint = state.endpoint(&headers);
    let Some(setup) = state
        .ui_setup
        .as_ref()
        .filter(|s| s.is_local_request(peer, &headers) && same_origin(&headers, &endpoint.issuer))
    else {
        return failure(
            StatusCode::FORBIDDEN,
            "Open Connected clients on the Mac running Orbit.",
        );
    };
    let Some(id) = parse_grant_id(&raw) else {
        return failure(StatusCode::NOT_FOUND, "No such grant.");
    };
    let _lock = setup.lock.lock().await;
    match state.auth.grant(id).await {
        Ok(Some(g)) if g.client_id == "orbit-setup-claude-code" && g.is_active(chrono::Utc::now()) => {}
        Err(e) => return internal(e),
        _ => return failure(StatusCode::FORBIDDEN, "Choose an active Claude Code grant."),
    }
    let rows = match state.auth.connections().await {
        Ok(r) => r,
        Err(e) => return internal(e),
    };
    if !rows.iter().any(|c| c.grant_id == id && !c.direct) {
        return failure(StatusCode::CONFLICT, "Refresh Connected clients to check this grant.");
    }
    let token = match state.auth.issue_static_token(id, &endpoint.resource).await {
        Ok(t) => t,
        Err(e) => return internal(e),
    };
    let install = async {
        use tokio::io::AsyncWriteExt;
        let mut child = Command::new(&setup.bin)
            .args([
                "setup",
                "--url",
                &endpoint.issuer,
                "--client",
                "claude-code",
                "--static-token",
                "--replace-static",
                "--claude-token-stdin",
                "--yes",
            ])
            .env_remove("ORBIT_TOKEN")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let mut pipe = child.stdin.take().expect("piped input");
        pipe.write_all(token.as_bytes()).await?;
        drop(pipe);
        child.wait().await
    };
    if !matches!(tokio::time::timeout(std::time::Duration::from_secs(15),install).await,Ok(Ok(status)) if status.success())
    {
        if let Err(e) = state.auth.revoke_token(&token).await {
            return internal(e);
        }
        return failure(
            StatusCode::CONFLICT,
            "Claude Code setup failed. Check for custom Orbit settings or another process editing Claude’s configuration. The new credential was revoked.",
        );
    }
    setup_result(
        &state,
        StatusCode::OK,
        &session,
        "Claude Code configured",
        "<p>Open a new Claude Code session or reconnect Orbit in Claude. Your permissions and expiry are unchanged. You can change access or revoke it here.</p>",
    )
    .await
}

async fn permissions(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    RawForm(body): RawForm,
) -> Response {
    let (session, fields) = match checked(&state, &headers, &body).await {
        Ok(data) => data,
        Err(response) => return *response,
    };
    let Some(id) = parse_grant_id(&id) else {
        return failure(StatusCode::NOT_FOUND, "No such client grant.");
    };
    let Some(profile @ (Profile::ReadOnly | Profile::CodingAgent)) =
        fields.get("profile").and_then(|p| Profile::parse(p))
    else {
        return failure(StatusCode::BAD_REQUEST, "Choose read-only or read and write.");
    };
    if profile == Profile::CodingAgent && !session.fresh {
        return super::security::verify();
    }
    match state.auth.change_permissions(id, profile).await {
        Ok(true) => Redirect::to(PATH).into_response(),
        Ok(false) => failure(
            StatusCode::CONFLICT,
            "Grant inactive or permissions outside the requested scopes. Reconnect the client.",
        ),
        Err(error) => internal(error),
    }
}

async fn revoke(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    RawForm(body): RawForm,
) -> Response {
    if let Err(response) = checked(&state, &headers, &body).await {
        return *response;
    }
    let Some(id) = parse_grant_id(&id) else {
        return failure(StatusCode::NOT_FOUND, "No such client grant.");
    };
    match state.auth.revoke_grant(id).await {
        Ok(_) => Redirect::to(PATH).into_response(),
        Err(error) => internal(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn local_setup_requires_a_loopback_listener_and_matching_request() {
        let bin = env::current_exe().unwrap();
        let issuer = "http://127.0.0.1:8787";
        let loopback = "127.0.0.1:8787".parse().unwrap();
        assert!(LocalSetup::for_listener(&bin, issuer, "0.0.0.0:8787".parse().unwrap()).is_none());
        assert!(LocalSetup::for_listener(&bin, "http://127.0.0.1:9000", loopback).is_none());
        assert!(LocalSetup::for_listener(&bin, "https://orbit.example", loopback).is_none());
        let setup = LocalSetup::for_listener(&bin, issuer, loopback).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8787"));
        assert!(setup.is_local_request(Some(Extension(ConnectInfo(loopback))), &headers));
        assert!(!setup.is_local_request(None, &headers));
        let remote = "192.0.2.5:40000".parse().unwrap();
        assert!(!setup.is_local_request(Some(Extension(ConnectInfo(remote))), &headers));
        headers.insert(header::ORIGIN, HeaderValue::from_static("https://other.example"));
        headers.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
        assert!(!same_origin(&headers, issuer));
        headers.insert(header::ORIGIN, HeaderValue::from_static(issuer));
        assert!(same_origin(&headers, issuer));
    }
}
