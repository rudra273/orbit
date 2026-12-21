//! One stdio app-server per turn. Only Orbit-created thread IDs can be resumed.
use super::*;
use anyhow::bail;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    process::Command,
    time::timeout,
};

pub(super) async fn run(s: Arc<AppState>, chat: Chat, prompt: String, rx: mpsc::UnboundedReceiver<Control>) {
    let result = timeout(Duration::from_secs(3600), execute(&s.agents, &chat, &prompt, rx)).await;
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

async fn execute(
    agents: &Agents,
    chat: &Chat,
    prompt: &str,
    rx: mpsc::UnboundedReceiver<Control>,
) -> Result<&'static str> {
    let mut cmd = Command::new("codex");
    // Do not pass Orbit's database credentials, tokens or configured model keys to the child.
    cmd.env_clear();
    for key in ["HOME", "USER", "PATH", "TMPDIR", "LANG", "CODEX_HOME"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    let mut child = cmd
        .arg("app-server")
        .current_dir(&chat.project)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("Cannot start codex app-server. Check the Mac's PATH and Codex installation")?;
    let input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let result = drive(agents, chat, prompt, rx, input, output).await;
    // Give the server a chance to flush thread history on stdin EOF.
    if timeout(Duration::from_secs(3), child.wait()).await.is_err() {
        let _ = child.kill().await;
    }
    result
}

async fn send(input: &mut (impl AsyncWrite + Unpin), msg: Value) -> Result<()> {
    let mut line = serde_json::to_vec(&msg)?;
    line.push(b'\n');
    timeout(Duration::from_secs(10), async {
        input.write_all(&line).await?;
        input.flush().await
    })
    .await
    .context("Codex stopped reading requests")??;
    Ok(())
}

fn thread_request(chat: &Chat) -> Value {
    let mut params = json!({"cwd":chat.project,"sandbox":if chat.edit{"workspace-write"}else{"read-only"},
        "approvalPolicy":"on-request","approvalsReviewer":"user"});
    let method = if let Some(id) = &chat.thread {
        params["threadId"] = json!(id);
        params["excludeTurns"] = json!(true);
        "thread/resume"
    } else {
        "thread/start"
    };
    json!({"method":method,"id":2,"params":params})
}

async fn drive(
    agents: &Agents,
    chat: &Chat,
    prompt: &str,
    mut rx: mpsc::UnboundedReceiver<Control>,
    mut input: impl AsyncWrite + Unpin,
    output: impl AsyncRead + Unpin,
) -> Result<&'static str> {
    let mut lines = BufReader::new(output).lines();
    let client = json!({"name":"orbit","title":"Orbit","version":env!("CARGO_PKG_VERSION")});
    send(
        &mut input,
        json!({"method":"initialize","id":1,"params":{"clientInfo":client}}),
    )
    .await?;
    let mut thread = String::new();
    let mut turn = String::new();
    let mut stop_deadline = None;
    let mut patches = std::collections::HashMap::<String, Value>::new();
    loop {
        let line = tokio::select! {
            biased;
            _ = async {
                if let Some(deadline) = stop_deadline { tokio::time::sleep_until(deadline).await; }
                else { std::future::pending::<()>().await; }
            } => bail!("Codex did not acknowledge Stop. Check the project for unfinished work."),
            command=rx.recv()=>match command.context("Controller disconnected")?{
                Control::Stop=>{
                    if turn.is_empty(){return Ok("Stopped")}
                    send(&mut input,json!({"method":"turn/interrupt","id":4,"params":{"threadId":thread,"turnId":turn}})).await?;
                    stop_deadline = Some(tokio::time::Instant::now() + Duration::from_secs(8));
                    continue;
                }
                Control::Decide(request,allow)=>{
                    let params=&request["params"];
                    ensure!(params["threadId"]==thread && params["turnId"]==turn,"Stale approval");
                    let result=if request["method"]=="item/permissions/requestApproval"{
                        json!({"permissions":if allow{params["permissions"].clone()}else{json!({})},"scope":"turn"})
                    }else{
                        json!({"decision":if allow{"accept"}else{"decline"}})
                    };
                    send(&mut input,json!({"id":request["id"],"result":result})).await?;
                    agents.update(|s|s.chats[0].add("Decision",if allow{"Approved"}else{"Declined"},None));
                    continue;
                }
            },
            line=lines.next_line()=>line?.context("Codex disconnected. Check the CLI version and sign-in on your Mac.")?,
        };
        let msg: Value = serde_json::from_str(&line)?;
        let p = &msg["params"];
        let method = msg["method"].as_str().unwrap_or_default();
        if method.is_empty() {
            if let Some(error) = msg["error"]["message"].as_str() {
                bail!("{error}")
            }
            let r = &msg["result"];
            match msg["id"].as_i64() {
                Some(1) => {
                    send(&mut input, json!({"method":"initialized","params":{}})).await?;
                    send(&mut input, thread_request(chat)).await?;
                }
                Some(2) => {
                    let sandbox = if chat.edit { "workspaceWrite" } else { "readOnly" };
                    ensure!(
                        r["sandbox"]["type"] == sandbox
                            && r["approvalPolicy"] == "on-request"
                            && r["approvalsReviewer"] == "user"
                            && r["cwd"].as_str() == chat.project.to_str(),
                        "Codex returned different workspace or permission settings. Check your Codex configuration."
                    );
                    thread = r["thread"]["id"].as_str().context("Missing Codex thread ID")?.into();
                    ensure!(
                        chat.thread.as_ref().is_none_or(|id| *id == thread),
                        "Codex returned a different thread"
                    );
                    agents.update(|s| {
                        s.chats[0].thread = Some(thread.clone());
                        agents.save(s);
                    });
                    let params = json!({"threadId":thread,"input":[{"type":"text","text":prompt}]});
                    send(&mut input, json!({"method":"turn/start","id":3,"params":params})).await?;
                }
                Some(3) => turn = r["turn"]["id"].as_str().context("Missing turn ID")?.into(),
                _ => {}
            }
            continue;
        }
        if method == "turn/started" && p["threadId"] == thread && turn.is_empty() {
            turn = p["turn"]["id"].as_str().context("Missing turn ID")?.into();
        }
        if msg.get("id").is_some() {
            let kind = match method {
                "item/commandExecution/requestApproval" => Some("Run command"),
                "item/fileChange/requestApproval" => Some("Change files"),
                "item/permissions/requestApproval" => Some("Grant permissions for this turn"),
                _ => None,
            };
            if let Some(kind) = kind
                && stop_deadline.is_none()
                && !turn.is_empty()
                && p["threadId"] == thread
                && p["turnId"] == turn
            {
                let mut details = p.clone();
                if let Some(changes) = p["itemId"].as_str().and_then(|id| patches.get(id)) {
                    details["changes"] = changes.clone();
                }
                let details = serde_json::to_string_pretty(&details)?;
                ensure!(
                    details.len() <= 256 * 1024,
                    "Approval details too large to display safely"
                );
                agents.update(|s| {
                    s.pending.push(Approval {
                        id: Uuid::new_v4(),
                        kind: kind.into(),
                        details,
                        request: msg,
                    })
                });
            } else {
                send(
                    &mut input,
                    json!({"id":msg["id"],"error":{"code":-32601,"message":"Unsupported or stale request"}}),
                )
                .await?;
                agents.update(|s| s.chats[0].add("Unavailable", method, None));
            }
            continue;
        }
        if p["threadId"] != thread || thread.is_empty() {
            continue;
        }
        if method == "serverRequest/resolved" {
            agents.update(|s| s.pending.retain(|a| a.request["id"] != p["requestId"]));
        }
        if method == "turn/completed" && p["turn"]["id"] == turn {
            return match p["turn"]["status"].as_str() {
                Some("completed") => Ok("Completed"),
                Some("interrupted") => Ok("Stopped"),
                _ => bail!(
                    "{}",
                    p["turn"]["error"]["message"].as_str().unwrap_or("Codex turn failed")
                ),
            };
        }
        if p["turnId"] != turn || turn.is_empty() {
            continue;
        }
        match method {
            "item/agentMessage/delta" => agents.update(|s| {
                let chat = &mut s.chats[0];
                let id = p["itemId"].as_str().map(str::to_owned);
                let mut text = chat
                    .events
                    .iter()
                    .find(|e| e.item == id)
                    .map(|e| e.text.clone())
                    .unwrap_or_default();
                text.push_str(p["delta"].as_str().unwrap_or_default());
                chat.add("Codex", &text, id);
            }),
            "item/started" | "item/completed" => {
                let item = &p["item"];
                let Some(id) = item["id"].as_str() else { continue };
                let (kind, text) = match item["type"].as_str() {
                    Some("agentMessage") if method == "item/completed" => {
                        ("Codex", item["text"].as_str().unwrap_or_default().to_owned())
                    }
                    Some("commandExecution") => (
                        "Command",
                        format!(
                            "{} · {}",
                            item["status"].as_str().unwrap_or("running"),
                            item["command"].as_str().unwrap_or_default()
                        ),
                    ),
                    Some("fileChange") => {
                        if method == "item/started" {
                            patches.insert(id.to_owned(), item["changes"].clone());
                        } else {
                            patches.remove(id);
                        }
                        let files = item["changes"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|f| f["path"].as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        (
                            "Files",
                            format!("{} · {files}", item["status"].as_str().unwrap_or("editing")),
                        )
                    }
                    Some("mcpToolCall") => ("Tool", format!("{} · {}", item["tool"], item["status"])),
                    Some("webSearch") => ("Search", item["query"].as_str().unwrap_or_default().to_string()),
                    _ => continue,
                };
                agents.update(|s| s.chats[0].add(kind, &text, Some(id.to_owned())));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::form;
    use tokio::io::{duplex, split};

    #[tokio::test]
    async fn streamed_turn_approval_and_resume() {
        let folder = tempfile::tempdir().unwrap();
        let project = folder.path().canonicalize().unwrap();
        let agents = Agents {
            projects: vec![project.clone()],
            file: Some(project.join("state.json")),
            ..Default::default()
        };
        let mut fields = form(b"prompt=Review");
        assert!(agents.launch(&fields).is_err());
        fields.insert("project".into(), project.display().to_string());
        let (chat, prompt, rx) = agents.launch(&fields).unwrap();
        assert!(agents.launch(&fields).is_err());
        let (client, server) = duplex(8192);
        let (read, write) = split(client);
        let (server_read, mut server_write) = split(server);
        let mut lines = BufReader::new(server_read).lines();
        let simulate = async {
            macro_rules! read {
                () => {
                    serde_json::from_str::<Value>(&lines.next_line().await.unwrap().unwrap()).unwrap()
                };
            }
            macro_rules! emit {($($msg:tt)*)=>{send(&mut server_write,json!($($msg)*)).await.unwrap()}}
            assert_eq!(read!()["method"], "initialize");
            emit!({"id":1,"result":{}});
            assert_eq!(read!()["method"], "initialized");
            let start = read!();
            assert_eq!(start["params"]["sandbox"], "read-only");
            emit!({"id":2,"result":{"thread":{"id":"th"},"cwd":project,"sandbox":{"type":"readOnly"},"approvalPolicy":"on-request","approvalsReviewer":"user"}});
            assert_eq!(read!()["params"]["input"][0]["text"], "Review");
            emit!({"id":3,"result":{"turn":{"id":"t"}}});
            emit!({"method":"item/agentMessage/delta","params":{"threadId":"th","turnId":"t","itemId":"a","delta":"Reading"}});
            emit!({"method":"item/commandExecution/requestApproval","id":9,"params":{"threadId":"th","turnId":"t","itemId":"b","command":"ls"}});
            loop {
                if !agents.state.lock().unwrap().pending.is_empty() {
                    break;
                }
                tokio::task::yield_now().await;
            }
            {
                let mut state = agents.state.lock().unwrap();
                assert_eq!(state.chats[0].events[1].text, "Reading");
                assert!(state.pending[0].details.contains("ls"));
                let mut decision = form(b"action=approve");
                decision.insert("approval".into(), state.pending[0].id.to_string());
                assert!(state.control(&decision).is_err());
                decision.insert("run".into(), chat.run.to_string());
                state.control(&decision).unwrap();
                assert!(state.control(&decision).is_err());
            }
            assert_eq!(read!(), json!({"id":9,"result":{"decision":"accept"}}));
            emit!({"method":"item/completed","params":{"threadId":"th","turnId":"t","item":{"type":"agentMessage","id":"a","text":"Done"}}});
            emit!({"method":"turn/completed","params":{"threadId":"th","turn":{"id":"t","status":"completed"}}});
        };
        let (result, ()) = timeout(Duration::from_secs(3), async {
            tokio::join!(drive(&agents, &chat, &prompt, rx, write, read), simulate)
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap(), "Completed");
        agents.update(|s| {
            s.active = None;
            assert_eq!(s.chats[0].events[1].text, "Done")
        });
        fields.insert("id".into(), chat.id.to_string());
        assert!(agents.launch(&fields).is_err());
        fields.insert("run".into(), chat.run.to_string());
        fields.insert("mode".into(), "edit".into());
        let (next, _, mut rx) = agents.launch(&fields).unwrap();
        let resume = thread_request(&next);
        assert_eq!(resume["method"], "thread/resume");
        assert_eq!(resume["params"]["threadId"], "th");
        assert_eq!(resume["params"]["sandbox"], "read-only");
        fields.insert("action".into(), "stop".into());
        let mut state = agents.state.lock().unwrap();
        assert!(state.control(&fields).is_err());
        fields.insert("run".into(), next.run.to_string());
        state.control(&fields).unwrap();
        assert!(matches!(rx.try_recv(), Ok(Control::Stop)));
        let saved: Vec<Chat> =
            serde_json::from_reader(std::fs::File::open(agents.file.as_ref().unwrap()).unwrap()).unwrap();
        assert_eq!(saved[0].thread.as_deref(), Some("th"));
    }
}
