//! Browse provider-owned conversations without sending a prompt. A browser
//! cannot supply a raw resume ID to launch: verify it in the project catalog first.
use super::*;
use anyhow::bail;
use std::{
    fs::File,
    io::{BufRead, Read, Seek, SeekFrom},
    path::Path,
    time::{Duration, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{ChildStdin, ChildStdout},
};

#[derive(Serialize)]
struct Entry {
    thread: String,
    title: String,
    updated: i64,
    linked: Option<Uuid>,
}

fn title(raw: &str) -> String {
    let text = raw.split_whitespace().take(32).collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        "Untitled session".into()
    } else {
        text.chars().take(140).collect()
    }
}

fn permitted(state: &Registry, chat: &Chat) -> Result<()> {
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
    let mut chat = Chat {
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
    let mut rows = if provider == Provider::Claude {
        let home = agents.home.clone();
        let target = chosen.map(str::to_owned);
        let (loaded, rows) = tokio::task::spawn_blocking(move || {
            let rows = claude(&home, &mut chat, target.as_deref())?;
            Ok::<_, anyhow::Error>((chat, rows))
        })
        .await??;
        chat = loaded;
        rows
    } else {
        remote_history(&mut chat, chosen).await?
    };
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
        chat.title = row.title;
        chat.thread = Some(row.thread);
        if chat.events.is_empty() {
            chat.add(
                "History",
                "No text preview available. Your next message resumes the original session.",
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

fn text_blocks(value: &Value) -> String {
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
    let slug = chat
        .project
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>();
    let root = home.join(".claude/projects");
    let dir = root.join(&slug);
    if !dir.exists() {
        return Ok(vec![]);
    }
    ensure!(dir.canonicalize()? == dir, "Unexpected Claude project location");
    let mut rows = vec![];
    for entry in std::fs::read_dir(dir)?.flatten() {
        let path = entry.path();
        let Some(id) = path.file_stem().and_then(|v| v.to_str()) else {
            continue;
        };
        if path.extension().is_none_or(|ext| ext != "jsonl")
            || Uuid::parse_str(id).is_err()
            || chosen.is_some_and(|c| c != id)
            || !entry.file_type().is_ok_and(|t| t.is_file())
        {
            continue;
        }
        let mut file = File::open(&path)?;
        let meta = file.metadata()?;
        let updated = meta
            .modified()?
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let mut name = None;
        let mut first = None;
        let mut verified = false;
        // Bound discovery reads even for transcripts containing embedded images.
        for m in records(&mut file, 512 * 1024) {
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
        if chosen.is_some() {
            file.seek(SeekFrom::Start(meta.len().saturating_sub(8 * 1024 * 1024)))?;
            for m in records(&mut file, 8 * 1024 * 1024) {
                if m["sessionId"] == id
                    && let Some((kind, text)) = claude_text(&m)
                {
                    chat.add(kind, &text, None);
                }
            }
        }
        rows.push(Entry {
            thread: id.into(),
            title: name.or(first).unwrap_or_else(|| "Claude Code session".into()),
            updated,
            linked: None,
        });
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

struct Rpc {
    input: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
}

impl Rpc {
    async fn send(&mut self, m: Value) -> Result<()> {
        self.input.write_all(format!("{m}\n").as_bytes()).await?;
        Ok(())
    }

    async fn call(&mut self, id: usize, method: &str, params: Value, mut observe: impl FnMut(&Value)) -> Result<Value> {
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
    let mut cmd = if agy {
        interactive::command(chat)
    } else {
        codex::command(&chat.project)
    };
    let mut child = cmd.spawn().context("Cannot start the agent CLI on the Mac.")?;
    let mut rpc = Rpc {
        input: child.stdin.take().unwrap(),
        lines: BufReader::new(child.stdout.take().unwrap()).lines(),
    };
    let info = json!({"name":"orbit","version":env!("CARGO_PKG_VERSION")});
    let init = if agy {
        json!({"protocolVersion":1,"clientCapabilities":{},"clientInfo":info})
    } else {
        json!({"clientInfo":info})
    };
    rpc.call(1, "initialize", init, |_| {}).await?;
    if !agy {
        rpc.send(json!({"method":"initialized","params":{}})).await?;
    }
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
            rows.push(Entry {
                thread: id.into(),
                title: title(name),
                updated,
                linked: None,
            });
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
    drop(rpc);
    if tokio::time::timeout(Duration::from_secs(1), child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
    }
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
