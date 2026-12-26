//! One existing, explicitly listed local Compose container per owner confirmation.
//! No compose files, project scripts, shell commands or remote daemon contexts are executed.
use super::*;
use crate::ui::{Form, Session, failure, security};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Manager {
    pending: Mutex<HashMap<Uuid, Ticket>>,
    serial: tokio::sync::Mutex<()>,
}
struct Ticket {
    session: Uuid,
    expires: Instant,
    folder: PathBuf,
    target: Container,
}
#[derive(Clone, PartialEq, Debug)]
struct Container {
    id: String,
    name: String,
    service: String,
    status: String,
}
impl Container {
    fn action(&self) -> &'static str {
        if self.status == "running" { "Stop" } else { "Start" }
    }
}

fn parse(line: &str, p: &Project) -> Option<Container> {
    let fields: Vec<_> = line.split('\t').collect();
    let [id, name, status, service, folder, ports] = fields.as_slice() else {
        return None;
    };
    if id.len() != 64
        || !id.bytes().all(|c| c.is_ascii_hexdigit())
        || !matches!(*status, "running" | "exited" | "created")
        || service.is_empty()
        || !p.services.split(',').any(|v| v.trim() == *service)
        || p.path.to_str() != Some(*folder)
        || ports.contains(":54329->")
        || *service == "postgres" && p.path.ends_with("orbit")
    {
        return None;
    }
    Some(Container {
        id: id.to_string(),
        name: name.to_string(),
        status: status.to_string(),
        service: service.to_string(),
    })
}

async fn docker(args: &[&str]) -> Result<String> {
    let mut socket = PathBuf::from("/var/run/docker.sock");
    if !socket.exists()
        && let Some(home) = std::env::var_os("HOME")
    {
        socket = PathBuf::from(home).join(".docker/run/docker.sock");
    }
    ensure!(socket.is_absolute());
    let mut cmd = tokio::process::Command::new("docker");
    cmd.env_remove("DOCKER_CONTEXT")
        .env_remove("DOCKER_HOST")
        .env_remove("DOCKER_TLS_VERIFY")
        .arg(format!("--host=unix://{}", socket.display()))
        .args(args)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(12), cmd.output()).await??;
    ensure!(out.status.success(), "Docker unavailable");
    Ok(String::from_utf8(out.stdout)?)
}

async fn inventory(p: &Project) -> Result<Vec<Container>> {
    ensure!(p.path.canonicalize()? == p.path && p.enabled);
    let filter = format!("label=com.docker.compose.project.working_dir={}", p.path.display());
    let fmt = "{{.ID}}\t{{.Names}}\t{{.State}}\t{{.Label \"com.docker.compose.service\"}}\t{{.Label \"com.docker.compose.project.working_dir\"}}\t{{.Ports}}";
    let output = docker(&[
        "container",
        "ls",
        "--all",
        "--no-trunc",
        "--filter",
        &filter,
        "--format",
        fmt,
    ])
    .await?;
    Ok(output.lines().filter_map(|line| parse(line, p)).collect())
}

fn take(manager: &Manager, session: Uuid, id: Uuid) -> Result<Ticket> {
    let mut pending = manager.pending.lock().unwrap();
    pending.retain(|_, t| t.expires > Instant::now());
    ensure!(
        pending.get(&id).is_some_and(|t| t.session == session),
        "Expired confirmation"
    );
    pending.remove(&id).context("Expired")
}

async fn review(s: &AppState, session: &Session, f: &Form) -> Result<String> {
    let manager = &s.agents.services;
    let _lock = manager.serial.try_lock()?;
    let ticket = match f.get("ticket") {
        Some(v) => Some(take(manager, session.id, Uuid::parse_str(v)?)?),
        None => None,
    };
    let p =
        {
            let state = s.agents.state.lock().unwrap();
            let p = state
                .projects
                .iter()
                .find(|p| p.enabled && Some(&p.name) == f.get("project"))
                .context("Unknown project")?;
            ensure!(!state.chats.iter().any(|c| state.active.contains_key(&c.run)
                && (c.project.starts_with(&p.path) || p.path.starts_with(&c.project))));
            p.clone()
        };
    let mut items = inventory(&p).await?;
    let mut body = format!(
        "<header class=page-head><div><h1>Project services</h1><p class=block-note>Docker containers for {}</p></div><a class='button btn-ghost' href='/ui/settings/projects'>Projects</a></header>",
        esc(&p.name)
    );
    if let Some(t) = ticket {
        ensure!(t.folder == p.path && items.contains(&t.target) && t.expires > Instant::now());
        ensure!(!s.agents.nav_status().0);
        let id = &t.target.id;
        // TERM only. Docker stop would force-kill after a timeout.
        let args = if t.target.status == "running" {
            for name in [&t.target.service, &t.target.name] {
                ensure!(crate::ui::activity::allows_legacy_stop(s, name));
            }
            vec!["container", "kill", "--signal=TERM", id.as_str()]
        } else {
            vec!["container", "start", id.as_str()]
        };
        docker(&args).await?;
        tokio::time::sleep(Duration::from_millis(500)).await;
        items = inventory(&p).await?;
        let status = items
            .iter()
            .find(|c| c.id == *id)
            .map(|c| c.status.as_str())
            .unwrap_or("no longer listed");
        body += &format!(
            "<p role=status>{} requested for {} · current state {status}</p>",
            t.target.action(),
            esc(&t.target.name)
        );
    }
    body += "<p>First check what else uses it. <b>Start</b> runs the container again as it was set up. <b>Stop</b> asks it to quit, which can interrupt work. Confirm one at a time, within 60 seconds.</p>";
    if items.is_empty() {
        body += "<p>No matching containers. Check the service names saved for this folder.</p>";
    }
    let mut pending = manager.pending.lock().unwrap();
    pending.retain(|_, t| t.expires > Instant::now() && t.session != session.id);
    ensure!(pending.len() + items.len() <= 256);
    for target in items {
        let key = Uuid::new_v4();
        body += &format!(
            "<form class='block card' action='/ui/agents/services' method=post><input type=hidden name=csrf value='{}'><input type=hidden name=project value=\"{}\"><input type=hidden name=ticket value='{key}'><h2>{}</h2><p>{} · {} · {}</p><button>Confirm {}</button></form>",
            esc(&session.csrf),
            esc(&p.name),
            esc(&target.service),
            esc(&target.name),
            &target.id[..12],
            target.status,
            target.action()
        );
        pending.insert(
            key,
            Ticket {
                session: session.id,
                expires: Instant::now() + Duration::from_secs(60),
                folder: p.path.clone(),
                target,
            },
        );
    }
    Ok(body)
}

pub(super) async fn handle(State(s): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let (session, f) = match checked(&s, &headers, &body).await {
        Ok(v) => v,
        Err(e) => return *e,
    };
    if !session.fresh {
        return security::verify();
    }
    match review(&s, &session, &f).await {
        Ok(body) => Screen::setting("Agent folders").render(&s, &body).await,
        Err(_) => failure(
            StatusCode::CONFLICT,
            "Could not do that. Check that Docker is running and no agent is working in this folder. Then open Agent folders and try again.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_project_and_one_shot_confirmation() {
        let mut p = Project::new("/projects/app".into());
        p.services = "web, api".into();
        let row = format!("{}\tapp-web-1\trunning\tweb\t/projects/app\t80/tcp", "a".repeat(64));
        let target = parse(&row, &p).unwrap();
        assert_eq!(target.action(), "Stop");
        for bad in [
            row.replace("/app", "/app2"),
            row.replace("web", "db"),
            row.replace("80/tcp", "127.0.0.1:54329->5432/tcp"),
            row.replace("running", "paused"),
        ] {
            assert!(parse(&bad, &p).is_none());
        }
        let m = Manager::default();
        let session = Uuid::new_v4();
        let key = Uuid::new_v4();
        m.pending.lock().unwrap().insert(
            key,
            Ticket {
                target,
                session,
                expires: Instant::now() + Duration::from_secs(60),
                folder: p.path,
            },
        );
        assert!(take(&m, Uuid::new_v4(), key).is_err());
        assert!(take(&m, session, key).is_ok());
        assert!(take(&m, session, key).is_err());
    }
}
