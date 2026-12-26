//! Browse provider-owned conversations without sending a prompt. A browser
//! cannot supply a raw resume ID to launch: verify it in the project catalog first.
use super::*;
use anyhow::bail;
use std::{
    fs::File,
    io::{BufRead, Read},
    path::Path,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout},
};

/// Transcripts listed per project, newest first.
const LISTED: usize = 60;
/// How much of a transcript is loaded for reading.
const HISTORY: u64 = 8 * 1024 * 1024;

#[derive(Serialize)]
struct Entry {
    thread: String,
    title: String,
    preview: String,
    /// Name of the enabled project, in lists that cover several.
    project: String,
    updated: i64,
    linked: Option<Uuid>,
    /// Readable here, but only its own app can continue it.
    #[serde(rename = "viewOnly")]
    view_only: bool,
}

impl Entry {
    fn new(thread: &str, name: &str, preview: &str, updated: i64) -> Self {
        let title = title(name);
        let preview = if preview.trim().is_empty() {
            String::new()
        } else {
            self::title(preview)
        };
        Self {
            thread: thread.into(),
            preview: if preview == title { String::new() } else { preview },
            title,
            project: String::new(),
            updated,
            linked: None,
            view_only: false,
        }
    }
}

fn title(raw: &str) -> String {
    let text = raw.split_whitespace().take(32).collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        "Untitled session".into()
    } else {
        text.chars().take(140).collect()
    }
}

pub(super) fn permitted(state: &Registry, chat: &Chat) -> Result<()> {
    ensure!(
        state
            .projects
            .iter()
            .any(|p| p.enabled && p.path == chat.project && p.allowed.contains(&chat.provider)),
        "Select an enabled project and agent."
    );
    ensure!(
        chat.project.is_dir() && chat.project.canonicalize()? == chat.project,
        "Project folder is unavailable."
    );
    Ok(())
}

fn linked(state: &Registry, chat: &Chat, thread: &str) -> Option<Uuid> {
    state
        .chats
        .iter()
        .find(|c| c.project == chat.project && c.provider == chat.provider && c.thread.as_deref() == Some(thread))
        .map(|c| c.id)
}

pub(super) async fn handle(State(s): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let (_, fields) = match checked(&s, &headers, &body).await {
        Ok(v) => v,
        Err(r) => return *r,
    };
    let result = tokio::time::timeout(Duration::from_secs(45), browse(&s.agents, fields)).await;
    let mut response = match result {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => (StatusCode::CONFLICT, e.to_string()).into_response(),
        Err(_) => (StatusCode::GATEWAY_TIMEOUT, "The agent took too long. Try again.").into_response(),
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    response
}

async fn browse(agents: &Agents, fields: super::super::Form) -> Result<Value> {
    let provider = Provider::parse(fields.get("provider"))?;
    if fields.get("action").is_some_and(|a| a == "recent") {
        return recent(agents, provider).await;
    }
    let mut chat = Chat {
        view_only: false,
        id: Uuid::new_v4(),
        run: Uuid::new_v4(),
        project: fields.get("project").context("Choose a project")?.into(),
        provider,
        edit: fields.get("mode").is_some_and(|v| v == "edit"),
        thread: None,
        updated: 0,
        title: String::new(),
        status: "Ready".into(),
        events: vec![],
    };
    let chosen = match fields.get("action").map(String::as_str) {
        Some("list") => None,
        Some("open") => Some(fields.get("thread").context("Choose a session")?.as_str()),
        _ => bail!("Unknown history action"),
    };
    {
        let state = agents.state.lock().unwrap();
        permitted(&state, &chat)?;
        if let Some(thread) = chosen
            && let Some(id) = linked(&state, &chat, thread)
        {
            return Ok(json!({"id":id}));
        }
    }
    let mut rows = load(&agents.home, &mut chat, chosen).await?;
    let mut state = agents.state.lock().unwrap();
    permitted(&state, &chat)?;
    if let Some(thread) = chosen {
        let row = rows
            .into_iter()
            .find(|r| r.thread == thread)
            .context("Session unavailable in this project.")?;
        if let Some(id) = linked(&state, &chat, thread) {
            return Ok(json!({"id":id}));
        }
        ensure!(
            !state
                .chats
                .iter()
                .any(|c| c.provider == provider && c.thread.as_deref() == Some(thread)),
            "Session already linked to a different folder."
        );
        chat.updated = row.updated;
        chat.view_only = row.view_only;
        chat.title = row.title;
        chat.thread = Some(row.thread);
        if chat.events.is_empty() {
            chat.add(
                "History",
                "No text preview available. The original session keeps its full context.",
                None,
            );
        }
        let id = chat.id;
        state.insert_chat(chat)?;
        state.revision += 1;
        agents.save(&mut state);
        return Ok(json!({"id":id}));
    }
    for row in &mut rows {
        row.linked = linked(&state, &chat, &row.thread);
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.updated));
    Ok(json!({"sessions":rows}))
}

/// List a project's conversations, or load the text of the chosen one into `chat`.
async fn load(home: &Path, chat: &mut Chat, chosen: Option<&str>) -> Result<Vec<Entry>> {
    if chat.provider == Provider::Claude {
        let (home, target, mut copy) = (home.to_owned(), chosen.map(str::to_owned), chat.clone());
        let (loaded, rows) = tokio::task::spawn_blocking(move || {
            let rows = claude(&home, &mut copy, target.as_deref())?;
            Ok::<_, anyhow::Error>((copy, rows))
        })
        .await??;
        *chat = loaded;
        return Ok(rows);
    }
    if chat.provider == Provider::Antigravity
        && let Some(id) = chosen
        && let Some(row) = discover::all_conversations(home)
            .await
            .unwrap_or_default()
            .into_iter()
            .find(|c| c.desktop && c.id == id && c.folders.contains(&chat.project))
    {
        if let Some(path) = discover::antigravity_transcript(home, id) {
            antigravity_text(chat, &path)?;
        }
        return Ok(vec![conversation(&row)]);
    }
    remote_history(chat, chosen).await
}

/// When the provider last wrote to this conversation.
fn written(home: &Path, chat: &Chat) -> Option<i64> {
    let thread = chat.thread.as_deref()?;
    let path = match chat.provider {
        Provider::Claude => discover::claude_transcript(home, &chat.project, thread),
        Provider::Codex => discover::codex_rollout(home, thread)?,
        Provider::Antigravity => discover::antigravity_transcript(home, thread)?,
    };
    discover::modified(&path)
}

/// Bring in messages added on the Mac since Orbit last read this conversation. Orbit's own
/// records of earlier turns give way to the provider's transcript, which has every message.
pub(super) async fn sync(agents: &Agents, id: Uuid) -> Result<()> {
    let Ok(_single) = agents.syncing.try_lock() else {
        return Ok(());
    };
    let idle = |state: &Registry| {
        state
            .chats
            .iter()
            .find(|c| c.id == id && !state.active.contains_key(&c.run))
            .cloned()
    };
    let mut chat = {
        let state = agents.state.lock().unwrap();
        let Some(chat) = idle(&state) else { return Ok(()) };
        permitted(&state, &chat)?;
        chat
    };
    // Allow for the provider flushing a moment after Orbit's own turn ends.
    let Some(written) = written(&agents.home, &chat).filter(|at| *at > chat.updated + 2) else {
        return Ok(());
    };
    let thread = chat.thread.clone().context("No linked session")?;
    chat.events.clear();
    tokio::time::timeout(Duration::from_secs(20), load(&agents.home, &mut chat, Some(&thread))).await??;
    let mut state = agents.state.lock().unwrap();
    if chat.events.is_empty() || idle(&state).is_none_or(|c| c.run != chat.run) {
        return Ok(());
    }
    if let Some(current) = state.chats.iter_mut().find(|c| c.id == id) {
        current.events = chat.events;
        current.updated = written;
        state.revision += 1;
    }
    Ok(())
}

/// One provider's conversations across every project that allows it.
async fn recent(agents: &Agents, provider: Provider) -> Result<Value> {
    let projects: Vec<Project> = agents
        .state
        .lock()
        .unwrap()
        .projects
        .iter()
        .filter(|p| p.enabled && p.allowed.contains(&provider) && p.path.is_dir())
        .cloned()
        .collect();
    let mut errors = vec![];
    let mut rows: Vec<(PathBuf, Entry)> = vec![];
    match provider {
        _ if projects.is_empty() => {}
        Provider::Claude => {
            let home = agents.home.clone();
            let paths: Vec<_> = projects.iter().map(|p| (p.path.clone(), p.name.clone())).collect();
            (rows, errors) = tokio::task::spawn_blocking(move || {
                let mut found = vec![];
                let mut failed = vec![];
                for (path, name) in paths {
                    let mut chat = blank(provider, path.clone());
                    match claude(&home, &mut chat, None) {
                        Ok(list) => found.extend(list.into_iter().map(|e| (path.clone(), e))),
                        Err(_) => failed.push(name),
                    }
                }
                (found, failed)
            })
            .await?;
        }
        Provider::Codex => rows = codex_recent(&projects).await?,
        Provider::Antigravity => {
            for row in discover::all_conversations(&agents.home).await? {
                if let Some(p) = projects.iter().find(|p| row.folders.contains(&p.path)) {
                    rows.push((p.path.clone(), conversation(&row)));
                }
            }
        }
    }
    rows.sort_by_key(|(_, e)| std::cmp::Reverse(e.updated));
    rows.truncate(400);
    let state = agents.state.lock().unwrap();
    let sessions: Vec<_> = rows
        .into_iter()
        .map(|(path, mut entry)| {
            if let Some(p) = projects.iter().find(|p| p.path == path) {
                entry.project = p.name.clone();
            }
            entry.linked = linked(&state, &blank(provider, path), &entry.thread);
            entry
        })
        .collect();
    Ok(json!({"sessions":sessions,"errors":errors}))
}

fn blank(provider: Provider, project: PathBuf) -> Chat {
    Chat {
        provider,
        project,
        id: Uuid::nil(),
        run: Uuid::nil(),
        edit: false,
        view_only: false,
        thread: None,
        updated: 0,
        title: String::new(),
        status: "Ready".into(),
        events: vec![],
    }
}

fn conversation(row: &discover::Conversation) -> Entry {
    let name = if row.title.is_empty() { &row.preview } else { &row.title };
    let mut entry = Entry::new(&row.id, name, &row.preview, row.updated);
    entry.view_only = row.desktop;
    entry
}

/// Antigravity's desktop log. Tool arguments and results stay on the Mac.
fn antigravity_text(chat: &mut Chat, path: &Path) -> Result<()> {
    let (text, _) = discover::tail(path, HISTORY)?;
    for m in text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        let content = m["content"].as_str().unwrap_or_default();
        match m["type"].as_str() {
            Some("USER_INPUT") => {
                let request = content
                    .split_once("<USER_REQUEST>")
                    .and_then(|(_, rest)| rest.split_once("</USER_REQUEST>"))
                    .map_or(content, |(request, _)| request)
                    .trim();
                if !request.is_empty() {
                    chat.add("You", request, None);
                }
            }
            Some("PLANNER_RESPONSE") => {
                if !content.trim().is_empty() {
                    chat.add("Antigravity", content.trim(), None);
                }
                for call in m["tool_calls"].as_array().into_iter().flatten() {
                    chat.add("Tool", call["name"].as_str().unwrap_or("tool"), None);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn text_blocks(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.into();
    }
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| v["type"] == "text")
        .filter_map(|v| v["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

// Claude Code keeps one transcript per UUID in a project-specific directory.
// The directory naming scheme can collide, so also require matching cwd and sessionId.
fn claude(home: &Path, chat: &mut Chat, chosen: Option<&str>) -> Result<Vec<Entry>> {
    let dir = discover::claude_transcript(home, &chat.project, "")
        .parent()
        .context("Unexpected Claude project location")?
        .to_owned();
    if !dir.exists() {
        return Ok(vec![]);
    }
    ensure!(dir.canonicalize()? == dir, "Unexpected Claude project location");
    let mut files: Vec<_> = std::fs::read_dir(dir)?
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_file()))
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .filter_map(|path| {
            let id = path.file_stem()?.to_str()?.to_owned();
            (Uuid::parse_str(&id).is_ok() && chosen.is_none_or(|c| c == id)).then_some(())?;
            Some((discover::modified(&path)?, id, path))
        })
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    files.truncate(LISTED);
    let mut rows = vec![];
    for (updated, id, path) in files {
        let mut name = None;
        let mut first = None;
        let mut verified = false;
        // Bound discovery reads even for transcripts containing embedded images.
        for m in records(&mut File::open(&path)?, 512 * 1024) {
            if m["sessionId"] != id || m["isSidechain"] == true {
                continue;
            }
            if matches!(m["type"].as_str(), Some("user" | "assistant")) && m["cwd"].is_string() {
                verified = m["cwd"].as_str() == chat.project.to_str();
                if !verified {
                    break;
                }
            }
            if let Some(t) = m["customTitle"].as_str().or_else(|| m["aiTitle"].as_str()) {
                name = Some(title(t));
            }
            if first.is_none()
                && let Some(("You", text)) = claude_text(&m)
            {
                first = Some(title(&text));
            }
        }
        if !verified {
            continue;
        }
        let (text, _) = discover::tail(&path, if chosen.is_some() { HISTORY } else { 128 * 1024 })?;
        let mut last = String::new();
        // Titles are appended as they change, so in a long transcript the current one is near the end.
        let mut renamed = None;
        for m in text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
            if m["sessionId"] != id {
                continue;
            }
            if let Some(t) = m["customTitle"].as_str() {
                renamed = Some(title(t));
            } else if let Some(t) = m["aiTitle"].as_str()
                && renamed.is_none()
            {
                name = Some(title(t));
            }
            if let Some((kind, text)) = claude_text(&m) {
                if chosen.is_some() {
                    chat.add(kind, &text, None);
                } else {
                    last = text;
                }
            }
            if chosen.is_some() && m["type"] == "assistant" && m["isSidechain"] != true {
                for block in m["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] == "tool_use" {
                        chat.add("Tool", block["name"].as_str().unwrap_or("Claude tool"), None);
                    }
                }
            }
        }
        let name = renamed
            .or(name)
            .or(first)
            .unwrap_or_else(|| "Claude Code session".into());
        rows.push(Entry::new(&id, &name, &last, updated));
    }
    Ok(rows)
}

fn records(file: &mut File, size: u64) -> impl Iterator<Item = Value> {
    std::io::BufReader::new(file.take(size))
        .split(b'\n')
        .filter_map(|row| serde_json::from_slice(&row.ok()?).ok())
}

fn claude_text(m: &Value) -> Option<(&'static str, String)> {
    if m["isMeta"] == true || m["isSidechain"] == true || m["isCompactSummary"] == true {
        return None;
    }
    let kind = match m["type"].as_str()? {
        "user" => "You",
        "assistant" => "Claude Code",
        _ => return None,
    };
    let text = text_blocks(&m["message"]["content"]);
    (!text.trim().is_empty()).then_some((kind, text))
}

pub(super) struct Rpc {
    child: Child,
    input: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
}

impl Rpc {
    /// Start a provider's local server. It runs no turns here.
    pub(super) async fn start(chat: &Chat, experimental: bool) -> Result<Self> {
        let agy = chat.provider == Provider::Antigravity;
        let mut cmd = if agy {
            interactive::command(chat)
        } else {
            codex::command(&chat.project)
        };
        let mut child = cmd.spawn().context("Cannot start the agent CLI on the Mac.")?;
        let mut rpc = Self {
            input: child.stdin.take().unwrap(),
            lines: BufReader::new(child.stdout.take().unwrap()).lines(),
            child,
        };
        let info = json!({"name":"orbit","version":env!("CARGO_PKG_VERSION")});
        let init = if agy {
            json!({"protocolVersion":1,"clientCapabilities":{},"clientInfo":info})
        } else {
            json!({"clientInfo":info,"capabilities":{"experimentalApi":experimental}})
        };
        rpc.call(1, "initialize", init, |_| {}).await?;
        if !agy {
            rpc.send(json!({"method":"initialized","params":{}})).await?;
        }
        Ok(rpc)
    }

    pub(super) async fn close(self) {
        let Self {
            mut child,
            input,
            lines,
        } = self;
        drop((input, lines));
        if tokio::time::timeout(Duration::from_secs(1), child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
        }
    }

    async fn send(&mut self, m: Value) -> Result<()> {
        self.input.write_all(format!("{m}\n").as_bytes()).await?;
        Ok(())
    }

    pub(super) async fn call(
        &mut self,
        id: usize,
        method: &str,
        params: Value,
        mut observe: impl FnMut(&Value),
    ) -> Result<Value> {
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await?;
        while let Some(line) = self.lines.next_line().await? {
            let mut m: Value = serde_json::from_str(&line)?;
            if m.get("method").is_some() {
                if m.get("id").is_some() {
                    self.send(json!({"jsonrpc":"2.0","id":m["id"],"error":{"code":-32601,"message":"History browsing cannot run actions"}})).await?;
                } else if m["method"] == "session/update" {
                    observe(&m["params"]);
                }
            } else if m["id"] == id {
                if !m["error"].is_null() {
                    bail!("Cannot read sessions. Check the agent login on your Mac.")
                }
                return Ok(m["result"].take());
            }
        }
        bail!("Agent disconnected while loading history.")
    }
}

async fn remote_history(chat: &mut Chat, chosen: Option<&str>) -> Result<Vec<Entry>> {
    let agy = chat.provider == Provider::Antigravity;
    let mut rpc = Rpc::start(chat, false).await?;
    let mut rows = vec![];
    let mut params = json!({"cwd":chat.project});
    if !agy {
        params["limit"] = json!(100);
        params["sourceKinds"] = json!(["cli", "vscode", "appServer", "exec"]);
    }
    for page in 2..102 {
        let result = rpc
            .call(
                page,
                if agy { "session/list" } else { "thread/list" },
                params.clone(),
                |_| {},
            )
            .await?;
        let items = result[if agy { "sessions" } else { "data" }]
            .as_array()
            .context("Unexpected session list")?;
        for item in items {
            if item["cwd"].as_str() != chat.project.to_str() || item["ephemeral"] == true {
                continue;
            }
            let Some(id) = item[if agy { "sessionId" } else { "id" }].as_str() else {
                continue;
            };
            if chosen.is_some_and(|v| v != id) {
                continue;
            }
            let name = item[if agy { "title" } else { "name" }]
                .as_str()
                .or_else(|| item["preview"].as_str())
                .unwrap_or_default();
            let updated = item["updatedAt"]
                .as_i64()
                .or_else(|| {
                    item["updatedAt"]
                        .as_str()?
                        .parse::<chrono::DateTime<chrono::Utc>>()
                        .ok()
                        .map(|d| d.timestamp())
                })
                .unwrap_or_default();
            if !rows.iter().any(|r: &Entry| r.thread == id) {
                rows.push(Entry::new(id, name, "", updated));
            }
        }
        let Some(next) = result["nextCursor"].as_str().filter(|s| !s.is_empty()) else {
            break;
        };
        if chosen.is_some() && !rows.is_empty() {
            break;
        }
        params["cursor"] = json!(next);
    }
    if let Some(id) = chosen
        && !rows.is_empty()
    {
        if agy {
            let params = json!({"sessionId":id,"cwd":chat.project,"mcpServers":[]});
            let mut last = String::new();
            let mut chunk = String::new();
            rpc.call(103, "session/load", params, |p| {
                if p["sessionId"] != id {
                    return;
                }
                let u = &p["update"];
                let kind = match u["sessionUpdate"].as_str() {
                    Some("user_message_chunk") => "You",
                    Some("agent_message_chunk") => "Antigravity",
                    _ => return,
                };
                if let Some(text) = u["content"]["text"].as_str() {
                    if kind != last {
                        if !chunk.is_empty() {
                            chat.add(&last, &chunk, None);
                        }
                        chunk.clear();
                        last = kind.into();
                    }
                    if chunk.len() < 32768 {
                        chunk.push_str(text);
                    }
                }
            })
            .await?;
            if !chunk.is_empty() {
                chat.add(&last, &chunk, None);
            }
        } else {
            let result = rpc
                .call(
                    103,
                    "thread/turns/list",
                    json!({"threadId":id,"sortDirection":"desc","limit":20,"itemsView":"summary"}),
                    |_| {},
                )
                .await?;
            for turn in result["data"].as_array().context("Missing Codex history")?.iter().rev() {
                for item in turn["items"].as_array().into_iter().flatten() {
                    match item["type"].as_str() {
                        Some("userMessage") => chat.add("You", &text_blocks(&item["content"]), None),
                        Some("agentMessage") => chat.add("Codex", item["text"].as_str().unwrap_or_default(), None),
                        _ => {}
                    }
                }
            }
        }
    }
    rpc.close().await;
    Ok(rows)
}

/// Codex filters by several folders in one request. It can repeat a thread, so keep the newest.
async fn codex_recent(projects: &[Project]) -> Result<Vec<(PathBuf, Entry)>> {
    let paths: Vec<_> = projects.iter().map(|p| &p.path).collect();
    let mut rpc = Rpc::start(&blank(Provider::Codex, projects[0].path.clone()), false).await?;
    let mut rows: Vec<(PathBuf, Entry)> = vec![];
    let mut params = json!({"cwd":paths,"limit":100,"sortKey":"recency_at",
        "sourceKinds":["cli","vscode","appServer","exec"]});
    for page in 2..5 {
        let result = rpc.call(page, "thread/list", params.clone(), |_| {}).await?;
        for item in result["data"].as_array().context("Unexpected session list")? {
            let (Some(id), Some(cwd)) = (item["id"].as_str(), item["cwd"].as_str()) else {
                continue;
            };
            let Some(path) = paths.iter().find(|p| p.to_str() == Some(cwd)) else {
                continue;
            };
            if item["ephemeral"] == true || rows.iter().any(|(_, e)| e.thread == id) {
                continue;
            }
            let preview = item["preview"].as_str().unwrap_or_default();
            let name = item["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(preview);
            let updated = item["recencyAt"].as_i64().or_else(|| item["updatedAt"].as_i64());
            rows.push((
                (*path).clone(),
                Entry::new(id, name, preview, updated.unwrap_or_default()),
            ));
        }
        let Some(next) = result["nextCursor"].as_str().filter(|s| !s.is_empty()) else {
            break;
        };
        params["cursor"] = json!(next);
    }
    rpc.close().await;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::form;

    #[tokio::test]
    async fn verifies_project_and_reuses_original_claude_session() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap();
        let path = home.join("project");
        std::fs::create_dir(&path).unwrap();
        let slug = path
            .to_string_lossy()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect::<String>();
        let dir = home.join(".claude/projects").join(slug);
        std::fs::create_dir_all(&dir).unwrap();
        let id = Uuid::new_v4();
        let wrong = Uuid::new_v4();
        for (session, cwd) in [(id, &path), (wrong, &home)] {
            let data = [
                json!({"type":"user","sessionId":session,"cwd":cwd,"message":{"content":"Test task"}}),
                json!({"type":"assistant","sessionId":session,"cwd":cwd,"message":{"content":[{"type":"thinking","thinking":"private"},{"type":"text","text":"Result"}]}}),
                json!({"type":"user","sessionId":session,"cwd":cwd,"message":{"content":[{"type":"tool_result","content":"ignored"}]}}),
            ];
            std::fs::write(
                dir.join(format!("{session}.jsonl")),
                data.map(|x| x.to_string()).join("\n"),
            )
            .unwrap();
        }
        let a = Agents {
            home,
            ..Default::default()
        };
        let mut f = form(b"action=list&provider=claude");
        f.insert("project".into(), path.display().to_string());
        assert!(browse(&a, f.clone()).await.is_err());
        a.state.lock().unwrap().projects.push(Project::new(path));
        let rows = browse(&a, f.clone()).await.unwrap();
        assert_eq!(rows["sessions"].as_array().unwrap().len(), 1);
        f.insert("action".into(), "open".into());
        f.insert("thread".into(), wrong.to_string());
        assert!(browse(&a, f.clone()).await.is_err());
        f.insert("thread".into(), id.to_string());
        let first = browse(&a, f.clone()).await.unwrap();
        assert_eq!(first, browse(&a, f).await.unwrap());
        let s = a.state.lock().unwrap();
        assert!(s.active.is_empty());
        assert_eq!(s.chats.len(), 1);
        assert_eq!(s.chats[0].thread, Some(id.to_string()));
        assert_eq!(s.chats[0].events.len(), 2);
        assert_eq!(s.chats[0].events[1].text, "Result");
    }

    #[tokio::test]
    async fn recents_cover_enabled_projects_and_mac_messages_sync_in() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap();
        let agents = Agents {
            home: home.clone(),
            ..Default::default()
        };
        let row = |id: Uuid, cwd: &Path, kind: &str, text: &str| {
            json!({"type":kind,"sessionId":id,"cwd":cwd,"message":{"content":[{"type":"text","text":text},
                {"type":"tool_use","name":"Read","input":{"file_path":"private"}}]}})
            .to_string()
        };
        let mut open = None;
        for (name, enabled) in [("one", true), ("two", true), ("off", false)] {
            let path = home.join(name);
            std::fs::create_dir(&path).unwrap();
            let id = Uuid::new_v4();
            let file = discover::claude_transcript(&home, &path, &id.to_string());
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(
                &file,
                [row(id, &path, "user", name), row(id, &path, "assistant", "Reply")].join("\n"),
            )
            .unwrap();
            let mut project = Project::new(path.clone());
            project.enabled = enabled;
            agents.state.lock().unwrap().projects.push(project);
            open.get_or_insert((path, id, file));
        }
        let rows = browse(&agents, form(b"action=recent&provider=claude")).await.unwrap();
        let rows = rows["sessions"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .all(|r| r["title"] == r["project"] && r["preview"] == "Reply")
        );

        let (path, thread, file) = open.unwrap();
        let mut fields = form(b"action=open&provider=claude");
        fields.insert("project".into(), path.display().to_string());
        fields.insert("thread".into(), thread.to_string());
        let id = browse(&agents, fields).await.unwrap()["id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let texts = |agents: &Agents| -> Vec<String> {
            let state = agents.state.lock().unwrap();
            state.chats[0].events.iter().map(|e| e.text.clone()).collect()
        };
        assert_eq!(texts(&agents), ["one", "Reply", "Read"]);
        let more = [
            row(thread, &path, "user", "one"),
            row(thread, &path, "assistant", "Newer"),
        ]
        .join("\n");
        std::fs::write(&file, more).unwrap();
        sync(&agents, id).await.unwrap();
        assert_eq!(
            texts(&agents),
            ["one", "Reply", "Read"],
            "already read up to this second"
        );
        agents.state.lock().unwrap().chats[0].updated -= 60;
        sync(&agents, id).await.unwrap();
        assert_eq!(texts(&agents), ["one", "Newer", "Read"]);
        agents.state.lock().unwrap().projects[0].enabled = false;
        assert!(sync(&agents, id).await.is_err());
    }

    #[test]
    fn antigravity_log_keeps_messages_and_hides_tool_data() {
        let temp = tempfile::NamedTempFile::new().unwrap();
        let rows = [
            json!({"type":"USER_INPUT","content":"<USER_REQUEST>\nFix nav\n</USER_REQUEST>\n<ADDITIONAL_METADATA>x"}),
            json!({"type":"PLANNER_RESPONSE","content":"","tool_calls":[{"name":"run_command","args":{"CommandLine":"secret"}}]}),
            json!({"type":"GENERIC","content":"secret output"}),
            json!({"type":"PLANNER_RESPONSE","content":"Done","thinking":"private"}),
        ];
        std::fs::write(temp.path(), rows.map(|r| r.to_string()).join("\n")).unwrap();
        let mut chat = blank(Provider::Antigravity, PathBuf::new());
        antigravity_text(&mut chat, temp.path()).unwrap();
        let events: Vec<_> = chat.events.iter().map(|e| (e.kind.as_str(), e.text.as_str())).collect();
        assert_eq!(
            events,
            [("You", "Fix nav"), ("Tool", "run_command"), ("Antigravity", "Done")]
        );
    }

    #[tokio::test]
    #[ignore = "reads this Mac's saved conversations; needs ORBIT_HISTORY_TEST_PROJECT"]
    async fn local_recents() {
        let path = PathBuf::from(std::env::var_os("ORBIT_HISTORY_TEST_PROJECT").unwrap())
            .canonicalize()
            .unwrap();
        let agents = Agents {
            home: PathBuf::from(std::env::var_os("HOME").unwrap()),
            ..Default::default()
        };
        agents.state.lock().unwrap().projects.push(Project::new(path));
        for provider in ["codex", "claude", "antigravity"] {
            let start = std::time::Instant::now();
            let rows = browse(&agents, form(format!("action=recent&provider={provider}").as_bytes()))
                .await
                .unwrap();
            let rows = rows["sessions"].as_array().unwrap();
            let view_only = rows.iter().filter(|r| r["viewOnly"] == true).count();
            eprintln!(
                "{provider}: {} recent, {view_only} view only, {:?}",
                rows.len(),
                start.elapsed()
            );
            assert!(!rows.is_empty());
        }
    }

    #[tokio::test]
    #[ignore = "requires the three local providers and existing project sessions"]
    async fn local_session_previews() {
        let path = PathBuf::from(std::env::var_os("ORBIT_HISTORY_TEST_PROJECT").unwrap())
            .canonicalize()
            .unwrap();
        let agents = Agents {
            home: PathBuf::from(std::env::var_os("HOME").unwrap()),
            ..Default::default()
        };
        agents.state.lock().unwrap().projects.push(Project::new(path.clone()));
        for provider in ["claude", "codex", "antigravity"] {
            let mut fields = form(b"action=list");
            fields.insert("provider".into(), provider.into());
            fields.insert("project".into(), path.display().to_string());
            let rows = browse(&agents, fields.clone()).await.unwrap();
            let rows = rows["sessions"].as_array().unwrap();
            eprintln!("{provider}: {} sessions", rows.len());
            let thread = rows.last().unwrap()["thread"].as_str().unwrap();
            fields.insert("thread".into(), thread.into());
            fields.insert("action".into(), "open".into());
            browse(&agents, fields).await.unwrap();
            let s = agents.state.lock().unwrap();
            let chat = &s.chats[0];
            eprintln!("{} preview messages", chat.events.len());
            assert_eq!(chat.thread.as_deref(), Some(thread));
            assert!(chat.events.iter().any(|e| e.kind == "You" && !e.text.trim().is_empty()));
            assert!(s.active.is_empty());
        }
    }
}
