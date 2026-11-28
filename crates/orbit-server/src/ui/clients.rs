//! Owner onboarding and grant management. Only a loopback deployment with an
//! explicitly configured local Orbit CLI can update client files.

use super::{checked, esc, failure, internal, layout, signed_in, to_login, workspace};
use crate::AppState;
use axum::{
    Extension, Router,
    extract::{ConnectInfo, Path, RawForm, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use chrono::Utc;
use orbit_auth::grant::parse_grant_id;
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
            && headers.get(header::HOST).and_then(|host| host.to_str().ok()) == Some(&self.authority)
    }

    async fn run(&self, state: &AppState, selection: &[&str], apply: bool) -> std::io::Result<std::process::Output> {
        let _lock = self.lock.lock().await;
        let mut command = Command::new(&self.bin);
        command.args(["setup", "--url", &state.issuer]);
        for id in selection {
            command.args(["--client", id]);
        }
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
        .route("/ui/clients/grants/{id}/revoke", post(revoke))
}

fn supported(id: &str) -> bool {
    id != "claude-desktop" || cfg!(any(target_os = "macos", target_os = "windows"))
}

async fn index(State(state): State<Arc<AppState>>, peer: Peer, headers: HeaderMap) -> Response {
    let Some((_, session)) = signed_in(&state, &headers) else {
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
            let auth = if *oauth {
                "Browser authorization"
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
    let now = Utc::now();
    let active: String = grants
        .iter()
        .filter(|grant| grant.is_active(now))
        .map(|grant| {
            let label = clients
                .iter()
                .find(|client| client.client_id == grant.client_id)
                .map_or(grant.client_id.as_str(), |client| client.client_name.as_str());
            let access = match &grant.projects {
                None => "All projects".into(),
                Some(ids) if ids.is_empty() => "No projects".into(),
                Some(ids) => format!("{} selected projects", ids.len()),
            };
            format!(
                "<div class=grant-row><div><h3>{}</h3><p class=muted>{} · {access} · {} · max sensitivity {} · through {}</p></div>\
             <form method=post action=\"/ui/clients/grants/{}/revoke\"><input type=hidden name=csrf value=\"{csrf}\">\
             <button class=secondary aria-label=\"Revoke {} grant\">Revoke</button></form></div>",
                esc(label),
                grant.profile.title(),
                if grant.include_general {
                    "General memory included"
                } else {
                    "General memory excluded"
                },
                grant.ceiling.as_str(),
                grant.expires_at.date_naive(),
                grant.public_id(),
                esc(label),
            )
        })
        .collect();
    let grants = if active.is_empty() {
        "<p class=empty>No active client grants.</p>"
    } else {
        &active
    };
    let instructions = if local {
        "Pick the AI clients you use on this computer. You’ll review their configuration paths before Orbit writes them."
    } else {
        "Pick the AI clients you want to connect. Orbit will prepare a setup command to run on their computer."
    };
    layout(
        TITLE,
        &session,
        &format!(
            "<header class=page-head><p class=eyebrow>Integrations</p><h1>Connected clients</h1>\
         <p class=lede>Set up access for your AI tools and manage their permissions.</p></header>\
         <section class=panel><h2>Connect AI clients</h2><p class=muted>{instructions}</p>\
         <form method=post action=\"/ui/clients/setup\"><input type=hidden name=csrf value=\"{csrf}\">\
         <div class=client-grid>{options}</div><button name=action value=preview>Review setup</button></form></section>\
         <section class=panel><h2>Active grants</h2>{grants}</section>"
        ),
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

fn setup_result(status: StatusCode, session: &super::Session, heading: &str, content: &str) -> Response {
    workspace(
        status,
        TITLE,
        session,
        &format!(
            "<header class=page-head><p class=eyebrow>Connected clients</p><h1>{heading}</h1></header>\
         <section class=panel>{content}</section><a href=\"{PATH}\">Back to connected clients</a>"
        ),
    )
}

fn terminal_setup(issuer: &str, selection: &[&str]) -> String {
    // The options are fixed client names and an origin validated at server startup.
    let flags = selection.iter().map(|id| format!(" --client {id}")).collect::<String>();
    format!("orbit setup --url '{}'{flags}", issuer.replace('\'', "'\\''"))
}

async fn setup(State(state): State<Arc<AppState>>, peer: Peer, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let (session, fields) = match checked(&state, &headers, &body) {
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
            StatusCode::BAD_REQUEST,
            &session,
            "Choose your clients",
            "<p>Select at least one supported AI client.</p>",
        );
    }
    let selection: Vec<_> = CLIENTS
        .iter()
        .filter(|(id, _, _)| selected.iter().any(|value| value == *id))
        .map(|(id, _, _)| *id)
        .collect();
    let Some(action @ ("preview" | "apply")) = fields.get("action").map(String::as_str) else {
        return failure(StatusCode::BAD_REQUEST, "Invalid setup action.");
    };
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
            StatusCode::OK,
            &session,
            "Set up on your computer",
            &format!(
                "<p>Run this command on the computer running your AI clients. Set <code>ORBIT_TOKEN</code> there before applying setup.</p><pre>{}</pre>",
                esc(&terminal_setup(&state.issuer, &selection)),
            ),
        );
    };
    if !same_origin(&headers, &state.issuer) {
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

    let output = match local.run(&state, &selection, apply).await {
        Ok(output) => output,
        Err(error) => return internal(error),
    };
    // Setup prints paths and grant IDs, while the issued static token goes directly into the client file.
    let stdout = esc(&String::from_utf8_lossy(&output.stdout));
    if !output.status.success() {
        return setup_result(
            StatusCode::UNPROCESSABLE_ENTITY,
            &session,
            "Setup needs attention",
            &format!("<pre>{stdout}{}</pre>", esc(&String::from_utf8_lossy(&output.stderr)),),
        );
    }
    if apply {
        let oauth = if CLIENTS.iter().any(|(id, _, oauth)| *oauth && selection.contains(id)) {
            " In Claude Code or Codex, authenticate Orbit from the client’s MCP settings."
        } else {
            ""
        };
        return setup_result(
            StatusCode::OK,
            &session,
            "Client setup saved",
            &format!(
                "<p>Restart the selected clients.{oauth}</p>\
             <details><summary>Setup details</summary><pre>{stdout}</pre></details>"
            ),
        );
    }
    let hidden = selection
        .iter()
        .map(|id| format!("<input type=hidden name=client value=\"{id}\">"))
        .collect::<String>();
    setup_result(
        StatusCode::OK,
        &session,
        "Review client setup",
        &format!(
            "<p>Orbit will update the listed configuration files with the access shown below.</p><pre>{stdout}</pre>\
         <form method=post action=\"/ui/clients/setup\">{hidden}<input type=hidden name=csrf value=\"{}\">\
         <button name=action value=apply>Apply setup</button></form>",
            esc(&session.csrf),
        ),
    )
}

async fn revoke(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    RawForm(body): RawForm,
) -> Response {
    if let Err(response) = checked(&state, &headers, &body) {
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
