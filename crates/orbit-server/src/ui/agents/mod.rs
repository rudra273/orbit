//! Owner-only agent conversations. A turn belongs to the server, never to a browser connection.
mod activity;
mod background;
mod codex;
mod discover;
mod gate;
mod history;
mod images;
mod overview;
mod queue;
mod services;
mod usage;
mod workspace;
use images::Images;
mod interactive;
mod projects;
mod push;
pub(super) use overview::Running;
use projects::Project;

use super::{
    checked, esc, icons, pad,
    page::Script,
    shell::{Screen, Section},
    signed_in, to_login,
};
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
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::sync::mpsc;
use uuid::Uuid;

#[derive(Default)]
pub struct Agents {
    home: PathBuf,
    file: Option<PathBuf>,
    state: Mutex<Registry>,
    queue: Mutex<Vec<queue::Waiting>>,
    services: services::Manager,
    push: Option<Arc<push::Push>>,
    live: discover::Cache,
    /// Counts finished turns, so a scan that saw one of Orbit's processes is not reused.
    ended: std::sync::atomic::AtomicU64,
    syncing: tokio::sync::Mutex<()>,
    gate: gate::Gate,
}

#[derive(Default)]
struct Registry {
    projects: Vec<Project>,
    chats: Vec<Chat>,
    active: HashMap<Uuid, Active>,
    revision: u64,
    save_failed: bool,
    saved_revision: u64,
}

struct Active {
    root: Option<(i32, String)>,
    since: i64,
    progress: i64,
    tx: mpsc::UnboundedSender<Control>,
    pending: Vec<Approval>,
    writer: bool,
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
    /// Belongs to an app whose conversations no other client can continue.
    #[serde(default, rename = "viewOnly")]
    view_only: bool,
    thread: Option<String>,
    #[serde(default)]
    updated: i64,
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
    #[serde(skip)]
    lifetime: Arc<()>,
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
        (
            !state.active.is_empty(),
            state.active.values().map(|a| a.pending.len()).sum(),
        )
    }

    pub fn configure(&mut self, tenant: Uuid) -> Result<()> {
        let Some(home) = std::env::var_os("HOME") else {
            return Ok(());
        };
        self.home = PathBuf::from(home).canonicalize()?;
        let dir = self.home.join(".config/orbit/agents");
        let file = dir.join(format!("{tenant}.json"));
        let paths = std::env::var_os("ORBIT_CODEX_PROJECTS").unwrap_or_default();
        let projects = projects::load(
            &file,
            &self.home,
            std::env::split_paths(&paths).filter(|p| !p.as_os_str().is_empty()),
        )?;
        if !projects.is_empty() {
            std::fs::create_dir_all(&dir)?;
        }
        self.state.get_mut().unwrap().projects = projects;
        if file.try_exists()? {
            let state = self.state.get_mut().unwrap();
            state.chats = serde_json::from_reader(std::fs::File::open(&file)?)?;
        }
        self.push = push::Push::start(file.with_extension("push.json"))
            .map_err(|_| tracing::warn!("Agent push unavailable"))
            .ok();
        if self.state.get_mut().unwrap().projects.iter().any(|p| p.enabled)
            && let Err(error) = self.gate.listen(file.with_extension("sock"))
        {
            tracing::warn!(%error, "Claude approvals unavailable");
        }
        self.file = Some(file);
        self.recover();
        Ok(())
    }

    fn recover(&self) {
        let mut state = self.state.lock().unwrap();
        let mut alerts = vec![];
        for chat in &mut state.chats {
            if matches!(chat.status.as_str(), "Running" | "Stopping") {
                chat.status = "Interrupted".into();
                let text = if chat.provider == Provider::Claude {
                    "Orbit restarted. Claude Code may still be working on the Mac: check Running sessions. \
                     Its next approvals have to be answered there."
                } else {
                    "Orbit restarted. Check the last changes before continuing. Previous approvals have expired."
                };
                chat.add("Error", text, None);
                alerts.push(push::Alert::new(chat, "interrupted"));
            }
        }
        if !alerts.is_empty() {
            state.revision += 1;
            self.save(&mut state);
            if !state.save_failed
                && let Some(push) = &self.push
            {
                for alert in alerts {
                    push.notify(alert);
                }
            }
        }
    }

    fn checkpoint(&self) {
        let mut state = self.state.lock().unwrap();
        if state.saved_revision != state.revision || state.save_failed {
            self.save(&mut state);
        }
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
        if !state.save_failed {
            state.saved_revision = state.revision;
        }
    }

    // Ignore late callbacks after cancellation or a newer turn in this chat.
    fn update(&self, run: Uuid, f: impl FnOnce(&mut Chat, &mut Vec<Approval>)) {
        let mut state = self.state.lock().unwrap();
        let Registry { active, chats, .. } = &mut *state;
        let Some(task) = active.get_mut(&run) else { return };
        if let Some(chat) = chats.iter_mut().find(|c| c.run == run) {
            let previous = task.pending.len();
            task.progress = chrono::Utc::now().timestamp();
            chat.updated = task.progress;
            f(chat, &mut task.pending);
            if chat.status == "Stopping" {
                task.pending.clear();
            } else if task.pending.len() > previous
                && let Some(push) = &self.push
            {
                for approval in &task.pending[previous..] {
                    push.notify(push::Alert::approval(chat, approval));
                }
            }
            state.revision += 1;
        }
    }

    fn remember(&self, run: Uuid, thread: String) {
        let mut state = self.state.lock().unwrap();
        if state.active.contains_key(&run)
            && let Some(chat) = state.chats.iter_mut().find(|c| c.run == run)
        {
            chat.thread = Some(thread);
            state.revision += 1;
            self.save(&mut state);
        }
    }

    fn finish(&self, run: Uuid, status: &str, error: Option<String>) {
        let mut state = self.state.lock().unwrap();
        if state.active.remove(&run).is_none() {
            return;
        }
        self.ended.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(chat) = state.chats.iter_mut().find(|c| c.run == run) {
            if let Some(message) = error {
                chat.add("Error", &message, None);
            }
            chat.updated = chrono::Utc::now().timestamp();
            chat.status = status.into();
            if let Some(push) = &self.push
                && status != "Stopped"
            {
                push.notify(push::Alert::new(
                    chat,
                    if status == "Completed" { "completed" } else { "failed" },
                ));
            }
        }
        state.revision += 1;
        self.save(&mut state);
    }

    #[cfg(test)]
    fn launch(&self, fields: &super::Form) -> Result<(Chat, String, mpsc::UnboundedReceiver<Control>)> {
        self.launch_with_count(fields, 0)
    }
    fn launch_with_count(
        &self,
        fields: &super::Form,
        count: usize,
    ) -> Result<(Chat, String, mpsc::UnboundedReceiver<Control>)> {
        let prompt = fields.get("prompt").context("Enter a task")?.trim();
        ensure!(!prompt.is_empty() && prompt.len() <= 16000, "Enter a task up to 16 KB.");
        let mut state = self.state.lock().unwrap();
        ensure!(state.active.len() < 30, "All 30 task slots are in use.");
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
            ensure!(
                !state.active.contains_key(&old.run),
                "This conversation is already running."
            );
            ensure!(
                !old.view_only,
                "Only the Antigravity app can continue this conversation. Start a new one here."
            );
            old.clone()
        } else {
            let project = fields
                .get("project")
                .map(PathBuf::from)
                .context("Choose one of your agent folders.")?;
            Chat {
                provider: Provider::parse(fields.get("provider"))?,
                id: Uuid::new_v4(),
                run: Uuid::new_v4(),
                project,
                edit: fields.get("mode").is_some_and(|m| m == "edit"),
                view_only: false,
                thread: None,
                updated: 0,
                title: prompt.chars().take(72).collect(),
                status: String::new(),
                events: vec![],
            }
        };
        let project = state
            .projects
            .iter()
            .find(|p| p.path == chat.project && p.enabled)
            .context("Choose one of your agent folders.")?;
        ensure!(
            project.allowed.contains(&chat.provider),
            "This agent is turned off for this folder."
        );
        ensure!(
            chat.project.is_dir() && chat.project.canonicalize()? == chat.project,
            "Project unavailable"
        );
        // Antigravity default mode can write under the user's local rules.
        let writer = chat.edit || chat.provider == Provider::Antigravity;
        if writer {
            state.check_writer(&chat)?;
        }
        chat.run = Uuid::new_v4();
        chat.status = "Running".into();
        chat.updated = chrono::Utc::now().timestamp();
        if count == 0 {
            chat.add("You", prompt, None);
        } else {
            let label = if count == 1 { "image" } else { "images" };
            chat.add("You", &format!("{prompt}\n📎 {count} {label} attached"), None);
        }
        state.insert_chat(chat.clone())?;
        let (tx, rx) = mpsc::unbounded_channel();
        state.active.insert(
            chat.run,
            Active {
                root: None,
                since: chrono::Utc::now().timestamp(),
                progress: chrono::Utc::now().timestamp(),
                tx,
                pending: vec![],
                writer,
            },
        );
        state.revision += 1;
        self.save(&mut state);
        Ok((chat, prompt.to_owned(), rx))
    }
}

impl Chat {
    /// One line on what the current turn did last.
    fn latest(&self) -> Option<String> {
        let event = self.events.last().filter(|e| e.kind != "You")?;
        let text = event.text.split_whitespace().collect::<Vec<_>>().join(" ");
        Some(format!(
            "{}: {}",
            event.kind,
            text.chars().take(120).collect::<String>()
        ))
    }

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
            .rev()
            .take_while(|e| e.kind != "You")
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
    fn insert_chat(&mut self, chat: Chat) -> Result<()> {
        if let Some(index) = self.chats.iter().position(|c| c.id == chat.id) {
            ensure!(
                !self.active.contains_key(&self.chats[index].run),
                "Conversation running"
            );
            self.chats.remove(index);
        } else if self.chats.len() >= 30 {
            let index = self
                .chats
                .iter()
                .rposition(|c| !self.active.contains_key(&c.run))
                .context("All task slots are in use.")?;
            self.chats.remove(index);
        }
        self.chats.insert(0, chat);
        Ok(())
    }

    fn check_writer(&self, chat: &Chat) -> Result<()> {
        ensure!(
            !self.chats.iter().any(|c| c.id != chat.id
                && self.active.get(&c.run).is_some_and(|a| a.writer)
                && (chat.project.starts_with(&c.project) || c.project.starts_with(&chat.project))),
            "Another agent can edit this folder. Wait for it to finish or use a read-only task."
        );
        Ok(())
    }

    fn desktop_thread(&self, fields: &super::Form) -> Result<Uuid> {
        let id = Uuid::parse_str(fields.get("id").context("Missing chat")?)?;
        let chat = self
            .chats
            .iter()
            .find(|c| c.id == id && c.provider == Provider::Codex)
            .context("Choose a Codex chat.")?;
        ensure!(
            fields.get("run") == Some(&chat.run.to_string()),
            "Conversation changed. Refresh and retry."
        );
        ensure!(
            self.projects
                .iter()
                .any(|p| p.path == chat.project && p.enabled && p.allowed.contains(&Provider::Codex)),
            "Project or agent disabled."
        );
        Uuid::parse_str(chat.thread.as_deref().context("Waiting for Codex to start.")?).context("Invalid Codex thread")
    }

    fn control(&mut self, fields: &super::Form) -> Result<()> {
        let run = fields
            .get("run")
            .and_then(|s| Uuid::parse_str(s).ok())
            .context("Missing turn")?;
        let index = self
            .chats
            .iter()
            .position(|c| c.run == run && c.status == "Running")
            .context("Stale turn")?;
        let promote =
            fields.get("action").is_some_and(|a| a == "approve") && self.chats[index].provider == Provider::Codex;
        if promote {
            self.check_writer(&self.chats[index])?;
        }
        let current = &mut self.chats[index];
        let active = self.active.get_mut(&run).context("This task has ended.")?;
        let control = match fields.get("action").map(String::as_str) {
            Some("stop") => {
                current.status = "Stopping".into();
                active.pending.clear();
                Control::Stop
            }
            Some(action @ ("approve" | "decline")) => {
                let index = active
                    .pending
                    .iter()
                    .position(|a| fields.get("approval") == Some(&a.id.to_string()))
                    .context("Request has expired or was already answered.")?;
                let approval = active.pending.remove(index);
                active.writer |= promote;
                Control::Decide(approval.request, action == "approve")
            }
            _ => anyhow::bail!("Orbit did not understand that. Reload the page."),
        };
        self.revision += 1;
        active
            .tx
            .send(control)
            .map_err(|_| anyhow::anyhow!("This task has ended."))
    }
}

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/ui/agents", get(screen).post(action))
        .route("/ui/agents/state", get(snapshot))
        .route("/ui/agents/draft", axum::routing::post(draft))
        .route("/ui/agents/services", axum::routing::post(services::handle))
        .route("/ui/agents/push", axum::routing::post(push::handle))
        .route(
            "/ui/agent-worker.js",
            get(async || super::install::worker(include_str!("worker.js"))),
        )
        .route("/ui/agents/live", get(workspace::live).post(workspace::release))
        .route("/ui/agents/history", axum::routing::post(history::handle))
        .route("/ui/settings/projects", get(projects::screen).post(projects::change))
        .layer(DefaultBodyLimit::max(65536))
        .route(
            "/ui/agents/images",
            axum::routing::post(images::upload).layer(DefaultBodyLimit::max(images::BODY_LIMIT)),
        )
}

fn launch_turn(s: &Arc<AppState>, fields: &super::Form, images: Images) -> Result<Value> {
    let (chat, prompt, rx) = s.agents.launch_with_count(fields, images.len())?;
    let id = chat.id;
    let turn = chat.run;
    let worker = tokio::spawn(run(s.clone(), chat, prompt, rx, images));
    let state = s.clone();
    tokio::spawn(async move {
        if worker.await.is_err() {
            state.agents.finish(
                turn,
                "Failed",
                Some("Agent worker stopped unexpectedly. Review changes before retrying.".into()),
            );
        }
    });
    Ok(json!({"id":id}))
}

async fn open_desktop(s: &AppState, fields: &super::Form) -> Result<Value> {
    ensure!(cfg!(target_os = "macos"), "Open on Mac requires macOS.");
    let thread = s.agents.state.lock().unwrap().desktop_thread(fields)?;
    let status = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tokio::process::Command::new("/usr/bin/open")
            .env_clear()
            .kill_on_drop(true)
            .args(["-b", "com.openai.codex", &format!("codex://threads/{thread}")])
            .status(),
    )
    .await??;
    ensure!(status.success(), "Could not open the Codex desktop app.");
    Ok(json!({"opened":true}))
}

async fn action(State(s): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let (_, fields) = match checked(&s, &headers, &body).await {
        Ok(v) => v,
        Err(r) => return *r,
    };
    let result = if fields
        .get("action")
        .is_some_and(|v| v == "queue" || v == "cancel-queued")
    {
        queue::change(&s, &fields)
    } else if fields.get("action").is_some_and(|v| v == "send") {
        workspace::send(&s, &fields, Images::default()).await
    } else if fields.get("action").is_some_and(|v| v == "open-desktop") {
        open_desktop(&s, &fields).await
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
    let queued = queue::list(&s.agents);
    let state = s.agents.state.lock().unwrap();
    if view.revision == Some(state.revision) {
        return StatusCode::NO_CONTENT.into_response();
    }
    let mut chats: Vec<_> = state
        .chats
        .iter()
        .map(|c| {
            let active = state.active.get(&c.run);
            let project = state.projects.iter().find(|p| p.path == c.project);
            json!({"id":c.id,"run":c.run,"title":c.title,"status":c.status,
            "project":project.map(|p|p.name.clone()).unwrap_or_else(||project_label(&c.project)),
            "usage":c.reported_usage(),"provider":c.provider,"edit":c.edit,"active":active.is_some(),
            "updated":c.updated,"since":active.map(|a|a.since),"resumable":c.thread.is_some(),
            "pending":active.map_or(0,|a|a.pending.len()),"viewOnly":c.view_only,"latest":active.and_then(|_|c.latest()),
            "available":project.is_some_and(|p|p.enabled && p.allowed.contains(&c.provider))})
        })
        .collect();
    chats.sort_by_key(|row| (row["active"] != true, row["pending"] == 0));
    let selected = state.chats.iter().find(|c| Some(c.id) == view.id);
    let pending = selected
        .and_then(|c| state.active.get(&c.run))
        .map(|a| a.pending.as_slice())
        .unwrap_or_default();
    let projects = state.projects.iter().filter(|p| p.enabled).collect::<Vec<_>>();
    let active = chats
        .iter()
        .filter(|c| c["active"] == true)
        .map(|c| &c["id"])
        .collect::<Vec<_>>();
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(
            json!({"queued":queued,"revision":state.revision,"chats":chats,"active":active.first(),"running":active,"projects":projects,
        "chat":selected,"pending":pending,"saveFailed":state.save_failed}),
        ),
    )
        .into_response()
}

async fn screen(
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Some((_, session)) = signed_in(&s, &headers).await else {
        return to_login();
    };
    let list = !q.contains_key("id") && !q.contains_key("new");
    compose(&s, &session, "", None, list).await
}
async fn draft(State(s): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let (session, fields) = match checked(&s, &headers, &body).await {
        Ok(v) => v,
        Err(e) => return *e,
    };
    compose(
        &s,
        &session,
        fields.get("draft").map(String::as_str).unwrap_or(""),
        fields.get("brain").and_then(|v| Uuid::parse_str(v).ok()),
        false,
    )
    .await
}
/// `list` shows every session under the usual app bar. A task or a new one takes the whole window.
async fn compose(s: &AppState, session: &super::Session, draft: &str, brain: Option<Uuid>, list: bool) -> Response {
    let options = s
        .agents
        .state
        .lock()
        .unwrap()
        .projects
        .iter()
        .filter(|p| p.enabled)
        .map(|p| {
            format!(
                "<option value=\"{}\"{}>{}</option>",
                esc(&p.path.display().to_string()),
                if brain.is_some() && p.brain == brain {
                    " selected"
                } else {
                    ""
                },
                esc(&p.name)
            )
        })
        .collect::<String>();
    let body = format!(
        include_str!("page.html"),
        csrf = esc(&session.csrf),
        options = options,
        draft = esc(draft),
        setup = projects::setup(&s.agents, session).await,
        models = pad::models(s),
        plus_ico = icons::PLUS,
        close_ico = icons::CLOSE,
        back_ico = icons::BACK,
        more_ico = icons::MORE_VERT,
        refresh_ico = icons::REFRESH,
        spark_ico = icons::SPARK,
    );
    let screen = Screen::new(Section::Agents, "Agents").script(Script::Agents);
    if list {
        screen.class("is-agents is-list").render(s, &body).await
    } else {
        screen.class("is-agents").own_bar().focused(true).render(s, &body).await
    }
}

async fn run(s: Arc<AppState>, chat: Chat, prompt: String, rx: mpsc::UnboundedReceiver<Control>, images: Images) {
    let with_images = images.pending();
    let claude = chat.provider == Provider::Claude;
    let work = async {
        match chat.provider {
            Provider::Codex => codex::execute(&s.agents, &chat, &prompt, rx, images).await,
            Provider::Claude => background::execute(&s.agents, &chat, &prompt, rx, images).await,
            Provider::Antigravity => interactive::execute(&s.agents, &chat, &prompt, rx, images).await,
        }
    };
    let timed = tokio::time::timeout(std::time::Duration::from_secs(3600), work);
    tokio::pin!(timed);
    let result = loop {
        tokio::select! {
            result=&mut timed => break result,
            _=tokio::time::sleep(std::time::Duration::from_secs(15))=>s.agents.checkpoint()
        }
    };
    let (status, error) = match result {
        Ok(Ok(status)) => (status, None),
        // Claude Code gets files, so its errors never hold image data.
        Ok(Err(_)) if with_images && !claude => (
            "Failed",
            Some(
                "The agent could not use the images. Check that it is signed in and accepts images, then try again."
                    .into(),
            ),
        ),
        Ok(Err(e)) => ("Failed", Some(format!("{e:#}"))),
        Err(_) => (
            "Timed out",
            Some("The task ran for over an hour and was stopped.".into()),
        ),
    };
    s.agents.finish(chat.run, status, error);
}

#[cfg(test)]
mod parallel_tests {
    use super::*;
    use crate::ui::{Form, form};

    fn task(dir: &std::path::Path, provider: &str, mode: &str) -> Form {
        let mut fields = form(b"prompt=Test");
        fields.insert("project".into(), dir.to_string_lossy().into_owned());
        fields.insert("provider".into(), provider.to_owned());
        fields.insert("mode".into(), mode.to_owned());
        fields
    }

    #[test]
    fn provider_item_ids_can_repeat_across_turns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        let agents = Agents::default();
        agents.state.lock().unwrap().projects.push(Project::new(path.clone()));
        let (mut chat, _, _rx) = agents.launch(&task(&path, "codex", "read")).unwrap();
        chat.add("Claude Code", "earlier", Some("answer-1".into()));
        chat.add("You", "next", None);
        chat.add("Claude Code", "partial", Some("answer-1".into()));
        chat.add("Claude Code", "latest", Some("answer-1".into()));
        assert_eq!(
            chat.events.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(),
            ["Test", "earlier", "next", "latest"]
        );
    }

    #[test]
    fn desktop_open_uses_the_stored_codex_id_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        let agents = Agents::default();
        agents.state.lock().unwrap().projects.push(Project::new(path.clone()));
        let mut fields = task(&path, "codex", "read");
        let (chat, _, _rx) = agents.launch(&fields).unwrap();
        fields.insert("id".into(), chat.id.to_string());
        fields.insert("run".into(), chat.run.to_string());
        fields.insert("thread".into(), Uuid::new_v4().to_string());
        assert!(agents.state.lock().unwrap().desktop_thread(&fields).is_err());
        let thread = Uuid::new_v4();
        agents.remember(chat.run, thread.to_string());
        let mut state = agents.state.lock().unwrap();
        assert_eq!(state.desktop_thread(&fields).unwrap(), thread);
        state.projects[0].enabled = false;
        assert!(state.desktop_thread(&fields).is_err());
    }

    fn request(agents: &Agents, run: Uuid, marker: &str) -> Uuid {
        let id = Uuid::new_v4();
        agents.update(run, |chat, pending| {
            chat.add("Progress", marker, None);
            pending.push(Approval {
                lifetime: Default::default(),
                id,
                kind: "Test".into(),
                details: marker.into(),
                request: json!({"id":1,"marker":marker}),
            });
        });
        id
    }

    #[tokio::test]
    async fn parallel_progress_decisions_stop_and_completion_are_independent() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let a = root.join("orbit");
        let b = root.join("vidyalaya");
        for path in [&a, &b] {
            std::fs::create_dir(path).unwrap();
        }
        let agents = Agents::default();
        agents.state.lock().unwrap().projects = vec![Project::new(a.clone()), Project::new(b.clone())];
        let (first, _, mut rx1) = agents.launch(&task(&a, "codex", "edit")).unwrap();
        let (second, _, mut rx2) = agents.launch(&task(&b, "claude", "edit")).unwrap();
        let (third, _, _rx3) = agents.launch(&task(&a, "codex", "read")).unwrap();
        let (fourth, _, _rx4) = agents.launch(&task(&a, "claude", "read")).unwrap();
        assert!(agents.launch(&task(&a, "antigravity", "read")).is_err());
        let one = request(&agents, first.run, "first");
        let two = request(&agents, second.run, "second");
        agents.remember(first.run, "thread-a".into());
        agents.remember(second.run, "thread-b".into());
        assert_eq!(agents.nav_status(), (true, 2));
        let decide = |run: Uuid, id: Uuid| {
            agents
                .state
                .lock()
                .unwrap()
                .control(&form(format!("action=approve&run={run}&approval={id}").as_bytes()))
        };
        assert!(decide(first.run, two).is_err());
        decide(second.run, two).unwrap();
        assert!(matches!(rx2.try_recv(),Ok(Control::Decide(v,true)) if v["marker"]=="second"));
        assert!(rx1.try_recv().is_err());
        assert!(decide(second.run, two).is_err());
        agents
            .state
            .lock()
            .unwrap()
            .control(&form(format!("action=stop&run={}", first.run).as_bytes()))
            .unwrap();
        assert!(matches!(rx1.try_recv(), Ok(Control::Stop)));
        assert!(rx2.try_recv().is_err());
        assert!(decide(first.run, one).is_err());
        assert!(agents.launch(&task(&a, "claude", "edit")).is_err());
        agents.finish(first.run, "Stopped", None);
        agents.finish(fourth.run, "Completed", None);
        agents.finish(third.run, "Completed", None);
        agents.update(first.run, |_, _| panic!("late notification"));
        assert_eq!(agents.nav_status(), (true, 0));
        {
            let s = agents.state.lock().unwrap();
            assert_eq!(s.active.len(), 1);
            let other = s.chats.iter().find(|c| c.id == second.id).unwrap();
            assert_eq!(other.thread.as_deref(), Some("thread-b"));
            assert_eq!(other.events.last().unwrap().text, "second");
            assert_eq!(other.status, "Running");
        }
        let (next, _, _) = agents.launch(&task(&a, "claude", "edit")).unwrap();
        agents.finish(second.run, "Completed", None);
        agents.finish(next.run, "Completed", None);
        assert_eq!(agents.nav_status(), (false, 0));
    }

    #[test]
    fn active_conversations_survive_history_rotation() {
        let agents = Agents::default();
        let dir = std::env::current_dir().unwrap().canonicalize().unwrap();
        agents.state.lock().unwrap().projects.push(Project::new(dir.clone()));
        let fields = task(&dir, "codex", "read");
        let (original, _, _rx) = agents.launch(&fields).unwrap();
        for _ in 0..34 {
            let (other, _, _) = agents.launch(&fields).unwrap();
            agents.finish(other.run, "Completed", None);
        }
        let s = agents.state.lock().unwrap();
        assert_eq!(s.chats.len(), 30);
        assert!(s.chats.iter().any(|c| c.id == original.id));
    }
}
