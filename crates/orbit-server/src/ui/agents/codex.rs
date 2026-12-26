//! One stdio app-server per turn. Only locally verified thread IDs can be resumed.
use super::*;
use anyhow::bail;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    process::Command,
    time::timeout,
};

pub(super) async fn execute(
    agents: &Agents,
    chat: &Chat,
    prompt: &str,
    rx: mpsc::UnboundedReceiver<Control>,
    images: Images,
) -> Result<&'static str> {
    let mut child = command(&chat.project)
        .spawn()
        .context("Could not start Codex. Check that it is installed on the Mac.")?;
    agents.register(chat.run, child.id()).await;
    let input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let result = drive(agents, chat, prompt, rx, input, output, images).await;
    // Give the server a chance to flush thread history on stdin EOF.
    if timeout(Duration::from_secs(3), child.wait()).await.is_err() {
        let _ = child.kill().await;
    }
    result
}

async fn send(input: &mut (impl AsyncWrite + Unpin), msg: Value) -> Result<()> {
    let mut line = serde_json::to_vec(&msg)?;
    drop(msg);
    line.push(b'\n');
    timeout(Duration::from_secs(10), async {
        input.write_all(&line).await?;
        input.flush().await
    })
    .await
    .context("Codex stopped reading requests")??;
    Ok(())
}

// Project IDs belong to this Codex host. Match only a unique, exact root
// across all pages. Never infer membership from a project name or ancestor.
#[derive(Default)]
struct ProjectLookup {
    pages: usize,
    matched: Option<String>,
}

impl ProjectLookup {
    fn list(cursor: &Value) -> Value {
        json!({"id":5,"method":"project/list","params":{"limit":100,"cursor":cursor}})
    }

    fn next(&mut self, chat: &Chat, result: &Value) -> Value {
        self.pages += 1;
        let Some(projects) = result["data"].as_array() else {
            // Older app servers may not implement project/list.
            return thread_request(chat, None);
        };
        for project in projects {
            let matches = project["roots"].as_array().is_some_and(|roots| {
                roots.iter().any(|root| {
                    root["path"]
                        .as_str()
                        .is_some_and(|path| std::path::Path::new(path) == chat.project)
                })
            });
            if matches {
                let Some(id) = project["id"].as_str().filter(|id| !id.is_empty()) else {
                    return thread_request(chat, None);
                };
                if self.matched.as_deref().is_some_and(|other| other != id) {
                    return thread_request(chat, None);
                }
                self.matched = Some(id.into());
            }
        }
        match &result["nextCursor"] {
            Value::Null => thread_request(chat, self.matched.as_deref()),
            cursor @ Value::String(s) if !s.is_empty() && self.pages < 100 => Self::list(cursor),
            _ => thread_request(chat, None),
        }
    }
}

fn thread_request(chat: &Chat, project: Option<&str>) -> Value {
    let mut params = json!({"cwd":chat.project,"sandbox":if chat.edit{"workspace-write"}else{"read-only"},
        "approvalPolicy":"on-request","approvalsReviewer":"user"});
    let method = if let Some(id) = &chat.thread {
        params["threadId"] = json!(id);
        params["excludeTurns"] = json!(true);
        "thread/resume"
    } else {
        if let Some(id) = project {
            params["projectId"] = json!(id);
        }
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
    mut images: Images,
) -> Result<&'static str> {
    let mut lines = BufReader::new(output).lines();
    let client = json!({"name":"orbit","title":"Orbit","version":env!("CARGO_PKG_VERSION")});
    let mut lookup = ProjectLookup::default();
    send(
        &mut input,
        json!({"method":"initialize","id":1,"params":{"clientInfo":client,"capabilities":{"experimentalApi":chat.thread.is_none()}}}),
    )
    .await?;
    let mut thread = String::new();
    let mut turn = String::new();
    let mut stop_deadline = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let mut patches = std::collections::HashMap::<String, Value>::new();
    loop {
        let line = tokio::select! {
            biased;
            _=tokio::time::sleep_until(deadline), if images.pending()=>bail!("Image handoff timed out"),
            _ = async {
                if let Some(deadline) = stop_deadline { tokio::time::sleep_until(deadline).await; }
                else { std::future::pending::<()>().await; }
            } => bail!("Codex did not acknowledge Stop. Check the project for unfinished work."),
            command=rx.recv()=>match command.context("Orbit lost contact with the agent.")?{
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
                    agents.update(chat.run,|c,_|c.add("Decision",if allow{"Approved"}else{"Declined"},None));
                    continue;
                }
            },
            line=lines.next_line()=>line?.context("Codex disconnected. Check the CLI version and sign-in on your Mac.")?,
        };
        let msg: Value = serde_json::from_str(&line)?;
        let p = &msg["params"];
        let method = msg["method"].as_str().unwrap_or_default();
        if method.is_empty() {
            if msg["id"] == 5 && chat.thread.is_none() {
                send(&mut input, lookup.next(chat, &msg["result"])).await?;
                continue;
            }
            if let Some(error) = msg["error"]["message"].as_str() {
                bail!("{error}")
            }
            let r = &msg["result"];
            match msg["id"].as_i64() {
                Some(1) => {
                    send(&mut input, json!({"method":"initialized","params":{}})).await?;
                    let request = if chat.thread.is_some() {
                        thread_request(chat, None)
                    } else {
                        ProjectLookup::list(&Value::Null)
                    };
                    send(&mut input, request).await?;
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
                    agents.remember(chat.run, thread.clone());
                    let mut request = json!({"method":"turn/start","id":3,"params":{"threadId":thread}});
                    request["params"]["input"] = images.blocks(Provider::Codex, prompt);
                    send(&mut input, request).await?;
                    images.handed_off();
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
                    "This request is too long to show safely, so it can’t be approved here."
                );
                agents.update(chat.run, |_, pending| {
                    pending.push(Approval {
                        lifetime: Default::default(),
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
                agents.update(chat.run, |c, _| c.add("Unavailable", method, None));
            }
            continue;
        }
        if p["threadId"] != thread || thread.is_empty() {
            continue;
        }
        if method == "serverRequest/resolved" {
            agents.update(chat.run, |_, pending| {
                pending.retain(|a| a.request["id"] != p["requestId"])
            });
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
            "thread/tokenUsage/updated" => agents.usage(chat, p),
            "item/agentMessage/delta" => agents.update(chat.run, |chat, _| {
                let id = p["itemId"].as_str().map(str::to_owned);
                let mut text = chat
                    .events
                    .iter()
                    .rev()
                    .take_while(|e| e.kind != "You")
                    .find(|e| id.is_some() && e.item == id)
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
                agents.update(chat.run, |c, _| c.add(kind, &text, Some(id.to_owned())));
            }
            _ => {}
        }
    }
}

pub(super) fn command(project: &std::path::Path) -> Command {
    let mut cmd = Command::new("codex");
    // Do not pass Orbit's database credentials, tokens or configured model keys to the child.
    cmd.env_clear();
    for key in ["HOME", "USER", "PATH", "TMPDIR", "LANG", "CODEX_HOME"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd.arg("app-server")
        .current_dir(project)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    cmd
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
            state: Mutex::new(Registry {
                projects: vec![Project::new(project.clone())],
                ..Default::default()
            }),
            file: Some(project.join("state.json")),
            ..Default::default()
        };
        let mut fields = form(b"prompt=Review");
        assert!(agents.launch(&fields).is_err());
        fields.insert("project".into(), project.display().to_string());
        let (chat, prompt, rx) = agents.launch(&fields).unwrap();
        fields.insert("id".into(), chat.id.to_string());
        assert!(agents.launch(&fields).is_err());
        for result in [
            Value::Null,
            json!({"data":[]}),
            json!({"data":[
                {"id":"a","roots":[{"path":project}]},{"id":"b","roots":[{"path":project}]}
            ]}),
        ] {
            let request = ProjectLookup::default().next(&chat, &result);
            assert_eq!(request["method"], "thread/start");
            assert!(request["params"].get("projectId").is_none());
        }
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
            assert_eq!(read!()["method"], "project/list");
            emit!({"id":5,"result":{"data":[{"id":"other","roots":[{"path":"/unrelated"}]}],"nextCursor":"page2"}});
            assert_eq!(read!()["params"]["cursor"], "page2");
            emit!({"id":5,"result":{"data":[{"id":"desktop-project","roots":[{"path":project}]}],"nextCursor":null}});
            let start = read!();
            assert_eq!(start["params"]["projectId"], "desktop-project");
            assert_eq!(start["params"]["sandbox"], "read-only");
            emit!({"id":2,"result":{"thread":{"id":"th"},"cwd":project,"sandbox":{"type":"readOnly"},"approvalPolicy":"on-request","approvalsReviewer":"user"}});
            assert_eq!(read!()["params"]["input"][0]["text"], "Review");
            emit!({"id":3,"result":{"turn":{"id":"t"}}});
            emit!({"method":"item/agentMessage/delta","params":{"threadId":"th","turnId":"t","itemId":"a","delta":"Reading"}});
            emit!({"method":"item/commandExecution/requestApproval","id":9,"params":{"threadId":"th","turnId":"t","itemId":"b","command":"ls"}});
            loop {
                if !agents.state.lock().unwrap().active[&chat.run].pending.is_empty() {
                    break;
                }
                tokio::task::yield_now().await;
            }
            {
                let mut state = agents.state.lock().unwrap();
                assert_eq!(state.chats[0].events[1].text, "Reading");
                assert!(state.active[&chat.run].pending[0].details.contains("ls"));
                let mut decision = form(b"action=approve");
                decision.insert("approval".into(), state.active[&chat.run].pending[0].id.to_string());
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
            tokio::join!(
                drive(&agents, &chat, &prompt, rx, write, read, Images::default()),
                simulate
            )
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap(), "Completed");
        agents.finish(chat.run, "Completed", None);
        assert_eq!(agents.state.lock().unwrap().chats[0].events[1].text, "Done");
        fields.insert("id".into(), chat.id.to_string());
        assert!(agents.launch(&fields).is_err());
        fields.insert("run".into(), chat.run.to_string());
        fields.insert("mode".into(), "edit".into());
        let (next, _, mut rx) = agents.launch(&fields).unwrap();
        let resume = thread_request(&next, Some("other-project"));
        assert!(resume["params"].get("projectId").is_none());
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
