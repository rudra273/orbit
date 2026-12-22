//! Owner-only agent conversations. A turn belongs to the server, never to a browser connection.
mod codex;
mod interactive;

use super::{checked, esc, icons, render_layout, signed_in, to_login};
use crate::AppState;
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Query, RawForm, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::sync::mpsc;
use uuid::Uuid;

#[derive(Default)]
pub struct Agents {
    projects: Vec<PathBuf>,
    file: Option<PathBuf>,
    state: Mutex<Registry>,
}

#[derive(Default)]
struct Registry {
    // Newest first. Only the first conversation may have an active turn.
    chats: Vec<Chat>,
    active: Option<mpsc::UnboundedSender<Control>>,
    pending: Vec<Approval>,
    revision: u64,
    save_failed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Provider {
    #[default]
    Codex,
    Claude,
    Antigravity,
}

impl Provider {
    fn parse(value: Option<&String>) -> Result<Self> {
        match value.map(String::as_str) {
            None | Some("codex") => Ok(Self::Codex),
            Some("claude") => Ok(Self::Claude),
            Some("antigravity") => Ok(Self::Antigravity),
            _ => anyhow::bail!("Unknown agent"),
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct Chat {
    #[serde(default)]
    provider: Provider,
    id: Uuid,
    run: Uuid,
    project: PathBuf,
    edit: bool,
    thread: Option<String>,
    title: String,
    status: String,
    events: Vec<Event>,
}
#[derive(Serialize, Deserialize, Clone)]
struct Event {
    kind: String,
    text: String,
    item: Option<String>,
}

#[derive(Serialize)]
struct Approval {
    id: Uuid,
    kind: String,
    details: String,
    #[serde(skip)]
    request: Value,
}
enum Control {
    Stop,
    Decide(Value, bool),
}

impl Agents {
    /// Live status for navigation indicators: `(has_active_turn, pending_approvals)`.
    pub fn nav_status(&self) -> (bool, usize) {
        let state = self.state.lock().unwrap();
        (state.active.is_some(), state.pending.len())
    }

    pub fn configure(&mut self, tenant: Uuid) -> Result<()> {
        let Some(paths) = std::env::var_os("ORBIT_CODEX_PROJECTS").filter(|s| !s.is_empty()) else {
            return Ok(());
        };
        let home = PathBuf::from(std::env::var_os("HOME").context("Missing HOME")?);
        for path in std::env::split_paths(&paths) {
            ensure!(
                path.is_absolute() && path.is_dir(),
                "Invalid ORBIT_CODEX_PROJECTS folder {}",
                path.display()
            );
            let dir = path.canonicalize()?;
            ensure!(
                dir.parent().is_some() && dir != home,
                "Choose individual project folders"
            );
            self.projects.push(dir);
        }
        let dir = home.join(".config/orbit/agents");
        std::fs::create_dir_all(&dir)?;
        let file = dir.join(format!("{tenant}.json"));
        if file.try_exists()? {
            let state = self.state.get_mut().unwrap();
            state.chats = serde_json::from_reader(std::fs::File::open(&file)?)?;
            for chat in &mut state.chats {
                if matches!(chat.status.as_str(), "Running" | "Stopping") {
                    chat.status = "Interrupted".into();
                }
            }
        }
        self.file = Some(file);
        Ok(())
    }

    fn save(&self, state: &mut Registry) {
        let Some(path) = &self.file else { return };
        let write = || -> Result<()> {
            let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
            serde_json::to_writer(&mut tmp, &state.chats)?;
            tmp.persist(path)?;
            Ok(())
        };
        state.save_failed = write().is_err();
    }

    fn update(&self, f: impl FnOnce(&mut Registry)) {
        let mut state = self.state.lock().unwrap();
        f(&mut state);
        state.revision += 1;
    }

    fn launch(&self, fields: &super::Form) -> Result<(Chat, String, mpsc::UnboundedReceiver<Control>)> {
        let prompt = fields.get("prompt").context("Enter a task")?.trim();
        ensure!(!prompt.is_empty() && prompt.len() <= 16000, "Enter a task up to 16 KB.");
        let mut state = self.state.lock().unwrap();
        ensure!(state.active.is_none(), "Another turn is running. Refresh to see it.");
        let mut chat = if let Some(id) = fields.get("id").filter(|id| !id.is_empty()) {
            let old = state
                .chats
                .iter()
                .find(|c| c.id.to_string() == *id)
                .context("Conversation unavailable")?;
            ensure!(
                fields.get("run") == Some(&old.run.to_string()),
                "Conversation changed. Reload before replying."
            );
            old.clone()
        } else {
            let project = fields
                .get("project")
                .and_then(|p| self.projects.iter().find(|d| d.to_str() == Some(p)))
                .context("Choose an enabled project")?;
            Chat {
                provider: Provider::parse(fields.get("provider"))?,
                id: Uuid::new_v4(),
                run: Uuid::new_v4(),
                project: project.clone(),
                edit: fields.get("mode").is_some_and(|m| m == "edit"),
                thread: None,
                title: prompt.chars().take(72).collect(),
                status: String::new(),
                events: vec![],
            }
        };
        ensure!(
            self.projects.contains(&chat.project) && chat.project.canonicalize()? == chat.project,
            "Project unavailable"
        );
        chat.run = Uuid::new_v4();
        chat.status = "Running".into();
        chat.add("You", prompt, None);
        state.chats.retain(|c| c.id != chat.id);
        state.chats.insert(0, chat.clone());
        state.chats.truncate(30);
        let (tx, rx) = mpsc::unbounded_channel();
        state.active = Some(tx);
        state.revision += 1;
        self.save(&mut state);
        Ok((chat, prompt.to_owned(), rx))
    }
}

impl Chat {
    fn add(&mut self, kind: &str, text: &str, item: Option<String>) {
        let mut text = text.to_owned();
        if text.len() > 32768 {
            text.truncate(text.floor_char_boundary(32768));
            text.push_str(" … [truncated]");
        }
        let event = Event {
            kind: kind.into(),
            text,
            item,
        };
        if let Some(old) = self
            .events
            .iter_mut()
            .find(|e| event.item.is_some() && e.item == event.item)
        {
            *old = event;
        } else {
            self.events.push(event);
        }
        while self.events.len() > 250 || self.events.iter().map(|e| e.text.len()).sum::<usize>() > 256 * 1024 {
            self.events.remove(0);
        }
    }
}

impl Registry {
    fn control(&mut self, fields: &super::Form) -> Result<()> {
        let tx = self.active.as_ref().context("This turn has ended.")?;
        let current = &mut self.chats[0];
        ensure!(
            fields.get("run") == Some(&current.run.to_string()) && current.status == "Running",
            "Stale turn"
        );
        let control = match fields.get("action").map(String::as_str) {
            Some("stop") => {
                current.status = "Stopping".into();
                self.pending.clear();
                Control::Stop
            }
            Some(action @ ("approve" | "decline")) => {
                let index = self
                    .pending
                    .iter()
                    .position(|a| fields.get("approval") == Some(&a.id.to_string()))
                    .context("Request has expired or was already answered.")?;
                let approval = self.pending.remove(index);
                Control::Decide(approval.request, action == "approve")
            }
            _ => anyhow::bail!("Unknown action"),
        };
        self.revision += 1;
        tx.send(control).map_err(|_| anyhow::anyhow!("Turn ended"))
    }
}

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/ui/agents", get(screen).post(action))
        .route("/ui/agents/state", get(snapshot))
        .layer(DefaultBodyLimit::max(65536))
}

async fn action(State(s): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let (_, fields) = match checked(&s, &headers, &body).await {
        Ok(v) => v,
        Err(r) => return *r,
    };
    let result = if fields.get("action").is_some_and(|v| v == "send") {
        s.agents.launch(&fields).map(|(chat, prompt, rx)| {
            let id = chat.id;
            tokio::spawn(run(s.clone(), chat, prompt, rx));
            json!({"id":id})
        })
    } else {
        s.agents.state.lock().unwrap().control(&fields).map(|_| json!({}))
    };
    match result {
        Ok(data) => Json(data).into_response(),
        Err(e) => (StatusCode::CONFLICT, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct View {
    id: Option<Uuid>,
    revision: Option<u64>,
}

fn project_label(path: &std::path::Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| path.display().to_string())
}

async fn snapshot(State(s): State<Arc<AppState>>, headers: HeaderMap, Query(view): Query<View>) -> Response {
    if signed_in(&s, &headers).await.is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let state = s.agents.state.lock().unwrap();
    if view.revision == Some(state.revision) {
        return StatusCode::NO_CONTENT.into_response();
    }
    let chats: Vec<_> = state
        .chats
        .iter()
        .map(|c| {
            json!({
                "id": c.id,
                "title": c.title,
                "status": c.status,
                "project": project_label(&c.project),
                "provider": c.provider,
                "edit": c.edit,
            })
        })
        .collect();
    let active = state.active.as_ref().map(|_| state.chats[0].id);
    let selected = state.chats.iter().find(|c| Some(c.id) == view.id);
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"revision":state.revision,"chats":chats,"active":active,
        "chat":selected,"pending":state.pending,"saveFailed":state.save_failed})),
    )
        .into_response()
}

async fn screen(State(s): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, session)) = signed_in(&s, &headers).await else {
        return to_login();
    };
    let options = s
        .agents
        .projects
        .iter()
        .map(|p| {
            format!(
                "<option value=\"{}\">{}</option>",
                esc(&p.display().to_string()),
                esc(&project_label(p))
            )
        })
        .collect::<String>();
    let body = format!(
        include_str!("page.html"),
        csrf = esc(&session.csrf),
        options = options,
        css = include_str!("style.css"),
        menu_ico = icons::MENU,
        plus_ico = icons::PLUS,
        close_ico = icons::CLOSE,
        agents_ico = icons::AGENTS,
    );
    render_layout(&s, "Agents", &session, &body).await
}

async fn run(s: Arc<AppState>, chat: Chat, prompt: String, rx: mpsc::UnboundedReceiver<Control>) {
    let work = async {
        match chat.provider {
            Provider::Codex => codex::execute(&s.agents, &chat, &prompt, rx).await,
            Provider::Claude | Provider::Antigravity => interactive::execute(&s.agents, &chat, &prompt, rx).await,
        }
    };
    let result = tokio::time::timeout(std::time::Duration::from_secs(3600), work).await;
    s.agents.update(|state| {
        state.pending.clear();
        state.active = None;
        let chat = &mut state.chats[0];
        chat.status = match result {
            Ok(Ok(status)) => status,
            Ok(Err(e)) => {
                chat.add("Error", &format!("{e:#}"), None);
                "Failed"
            }
            Err(_) => {
                chat.add("Error", "Turn exceeded one hour.", None);
                "Timed out"
            }
        }
        .into();
        s.agents.save(state);
    });
}
