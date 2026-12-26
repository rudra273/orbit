//! Claude Code streaming JSON and Antigravity Agent Client Protocol (ACP).
//! Each process handles one turn. Only persistent conversation IDs survive it.
use super::*;
use anyhow::bail;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    time::timeout,
};

pub(super) fn command(chat: &Chat) -> Command {
    let mut cmd = match chat.provider {
        Provider::Claude => {
            let mut c = Command::new("claude");
            c.args([
                "-p",
                "--verbose",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--include-partial-messages",
                "--permission-prompt-tool",
                "stdio",
                "--restricted",
                "--strict-mcp-config",
                "--permission-mode",
                "manual",
                "--tools",
                if chat.edit {
                    "Read,Glob,Grep,Edit,Write,Bash"
                } else {
                    "Read,Glob,Grep"
                },
            ]);
            if let Some(id) = &chat.thread {
                c.arg("--resume").arg(id);
            }
            c
        }
        Provider::Antigravity => {
            let local = std::env::var_os("HOME")
                .map(PathBuf::from)
                .map(|p| p.join(".local/bin/agy"));
            let mut c = Command::new(local.filter(|p| p.is_file()).unwrap_or_else(|| "agy".into()));
            c.args(["acp", "--sandbox"]);
            c
        }
        Provider::Codex => unreachable!(),
    };
    cmd.env_clear();
    for key in ["HOME", "USER", "PATH", "TMPDIR", "LANG"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd.current_dir(&chat.project)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    cmd
}

enum Step {
    Continue,
    Send(Value),
    Done(&'static str),
}

struct Turn<'a> {
    agents: &'a Agents,
    chat: &'a Chat,
    prompt: &'a str,
    session: Option<String>,
    message: usize,
    partial: String,
    answered: bool,
}

impl Turn<'_> {
    fn remember(&mut self, id: &Value) -> Result<()> {
        let id = id.as_str().context("Agent did not return a session ID")?;
        ensure!(
            !id.is_empty() && self.session.as_deref().is_none_or(|s| s == id),
            "Unexpected agent session"
        );
        if self.session.is_none() {
            self.session = Some(id.to_owned());
            self.agents.remember(self.chat.run, id.to_owned());
        }
        Ok(())
    }

    fn activity(&self, kind: &str, text: &str, item: Option<&str>) {
        let key = item.map(|id| format!("{}:{id}", self.chat.run));
        self.agents.update(self.chat.run, |c, _| c.add(kind, text, key));
    }

    fn text(&mut self, delta: &str) {
        if delta.is_empty() || self.partial.len() >= 32768 {
            return;
        }
        self.partial.push_str(delta);
        let label = if self.chat.provider == Provider::Claude {
            "Claude Code"
        } else {
            "Antigravity"
        };
        self.activity(label, &self.partial, Some(&format!("answer-{}", self.message)));
        self.answered = true;
    }

    fn boundary(&mut self) {
        if !self.partial.is_empty() {
            self.message += 1;
            self.partial.clear();
        }
    }

    fn ask(&self, kind: &str, details: Value, request: Value) -> Result<Step> {
        let details = serde_json::to_string_pretty(&details)?;
        ensure!(
            details.len() <= 256 * 1024,
            "Approval details too large to display safely"
        );
        self.agents.update(self.chat.run, |_, pending| {
            pending.push(Approval {
                lifetime: Default::default(),
                id: Uuid::new_v4(),
                kind: kind.into(),
                details,
                request,
            })
        });
        Ok(Step::Continue)
    }

    fn claude(&mut self, m: &Value) -> Result<Step> {
        match m["type"].as_str() {
            Some("system") if m["subtype"] == "init" => self.remember(&m["session_id"])?,
            Some("stream_event") => {
                let event = &m["event"];
                if event["type"] == "message_start" {
                    self.boundary();
                }
                if event["delta"]["type"] == "text_delta" {
                    self.text(event["delta"]["text"].as_str().unwrap_or_default());
                }
            }
            Some("assistant") => {
                let blocks = m["message"]["content"].as_array().context("Invalid Claude message")?;
                let mut text = vec![];
                for b in blocks {
                    if b["type"] == "tool_use" {
                        self.activity("Tool", b["name"].as_str().unwrap_or("Claude tool"), b["id"].as_str());
                    } else if b["type"] == "text" {
                        text.push(b["text"].as_str().unwrap_or_default());
                    }
                }
                if !text.is_empty() {
                    self.partial.clear();
                    self.text(&text.join("\n"));
                    self.boundary();
                }
            }
            Some("control_request") => {
                let req = &m["request"];
                if req["subtype"] != "can_use_tool" {
                    return Ok(Step::Send(
                        json!({"type":"control_response","response":{"subtype":"error","request_id":m["request_id"],"error":"Unsupported request"}}),
                    ));
                }
                let tool = req["tool_name"].as_str().context("Missing tool name")?;
                if !matches!(tool, "Read" | "Glob" | "Grep")
                    && !(self.chat.edit && matches!(tool, "Edit" | "Write" | "Bash"))
                {
                    return Ok(Step::Send(decision(Provider::Claude, m, false)?));
                }
                return self.ask(
                    &format!("Claude Code · {tool}"),
                    json!({"cwd":self.chat.project,"changes":req["input"],"request":req}),
                    m.clone(),
                );
            }
            Some("control_cancel_request") => self.agents.update(self.chat.run, |_, pending| {
                pending.retain(|a| a.request["request_id"] != m["request_id"])
            }),
            Some("result") => {
                self.agents.usage(self.chat, m);
                let text = m["result"].as_str().unwrap_or_default();
                if m["is_error"] == true || m["subtype"] != "success" {
                    bail!("Claude Code failed. Check `claude auth login` on the Mac. {text}")
                }
                if !self.answered {
                    self.text(text);
                }
                return Ok(Step::Done("Completed"));
            }
            _ => {}
        }
        Ok(Step::Continue)
    }

    fn agy(&mut self, m: &Value) -> Result<Step> {
        if !m["error"].is_null() {
            if m["error"]["code"] == -32000 {
                bail!("Sign in on the Mac with ~/.local/bin/agy login")
            }
            bail!(
                "Antigravity: {}",
                m["error"]["message"].as_str().unwrap_or("Request failed")
            )
        }
        let p = &m["params"];
        if let Some(method) = m["method"].as_str() {
            if method == "session/update" && p["sessionId"].as_str() == self.session.as_deref() {
                let u = &p["update"];
                match u["sessionUpdate"].as_str() {
                    Some("agent_message_chunk") if u["content"]["type"] == "text" => {
                        self.text(u["content"]["text"].as_str().unwrap_or_default())
                    }
                    Some("tool_call" | "tool_call_update") => {
                        self.boundary();
                        if let Some(title) = u["title"].as_str() {
                            self.activity("Tool", title, u["toolCallId"].as_str());
                        }
                    }
                    _ => {}
                }
            } else if method == "session/request_permission" {
                ensure!(
                    self.session.is_some() && p["sessionId"].as_str() == self.session.as_deref(),
                    "Wrong Antigravity session"
                );
                if option(p, "allow_once").is_none() {
                    return Ok(Step::Send(decision(Provider::Antigravity, m, false)?));
                }
                return self.ask(
                    "Antigravity · review action",
                    json!({"cwd":self.chat.project,"changes":p["toolCall"],"options":p["options"]}),
                    m.clone(),
                );
            } else if m.get("id").is_some() {
                return Ok(Step::Send(
                    json!({"jsonrpc":"2.0","id":m["id"],"error":{"code":-32601,"message":"Unsupported client request"}}),
                ));
            }
            return Ok(Step::Continue);
        }
        let r = &m["result"];
        if m["id"] == 4 {
            self.agents.usage(self.chat, r);
        }
        Ok(match m["id"].as_u64() {
            Some(1) => {
                let mut params = json!({"cwd":self.chat.project,"mcpServers":[]});
                let method = if let Some(id) = &self.session {
                    params["sessionId"] = json!(id);
                    "session/resume"
                } else {
                    "session/new"
                };
                Step::Send(rpc(2, method, params))
            }
            Some(2) => {
                if self.session.is_none() || r.get("sessionId").is_some() {
                    self.remember(&r["sessionId"])?;
                }
                let mode = if self.chat.edit { "accept-edits" } else { "default" };
                Step::Send(rpc(
                    3,
                    "session/set_mode",
                    json!({"sessionId":self.session,"modeId":mode}),
                ))
            }
            Some(3) => Step::Send(rpc(
                4,
                "session/prompt",
                json!({"sessionId":self.session,"prompt":[{"type":"text","text":self.prompt}]}),
            )),
            Some(4) => match r["stopReason"].as_str() {
                Some("end_turn") => Step::Done("Completed"),
                Some("cancelled") => Step::Done("Stopped"),
                _ => bail!("Antigravity stopped: {}", r["stopReason"]),
            },
            _ => Step::Continue,
        })
    }
}

fn rpc(id: u8, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}
fn option<'a>(p: &'a Value, kind: &str) -> Option<&'a str> {
    p["options"].as_array()?.iter().find(|o| o["kind"] == kind)?["optionId"].as_str()
}
fn decision(provider: Provider, m: &Value, allow: bool) -> Result<Value> {
    Ok(match provider {
        Provider::Claude => {
            let response = if allow {
                json!({"behavior":"allow","updatedInput":m["request"]["input"]})
            } else {
                json!({"behavior":"deny","message":"Declined by Orbit"})
            };
            json!({"type":"control_response","response":{"subtype":"success","request_id":m["request_id"],"response":response}})
        }
        Provider::Antigravity => {
            let choice = option(&m["params"], if allow { "allow_once" } else { "reject_once" });
            ensure!(!allow || choice.is_some(), "One-time approval unavailable");
            let outcome = match choice {
                Some(id) => json!({"outcome":"selected","optionId":id}),
                None => json!({"outcome":"cancelled"}),
            };
            json!({"jsonrpc":"2.0","id":m["id"],"result":{"outcome":outcome}})
        }
        Provider::Codex => unreachable!(),
    })
}

pub(super) async fn execute(
    agents: &Agents,
    chat: &Chat,
    prompt: &str,
    mut rx: mpsc::UnboundedReceiver<Control>,
    mut images: Images,
) -> Result<&'static str> {
    let claude = chat.provider == Provider::Claude;
    let help = if claude {
        "Check Claude Code and run claude auth login on your Mac."
    } else {
        "Check Antigravity CLI and run ~/.local/bin/agy login on your Mac."
    };
    let mut child = command(chat).spawn().context(help)?;
    agents.register(chat.run, child.id()).await;
    let mut input = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut turn = Turn {
        agents,
        chat,
        prompt,
        session: chat.thread.clone(),
        message: 0,
        partial: String::new(),
        answered: false,
    };
    let mut step = Step::Send(if claude {
        json!({"type":"user","message":{"role":"user","content":prompt},"parent_tool_use_id":null,"session_id":chat.thread.as_deref().unwrap_or("")})
    } else {
        rpc(
            1,
            "initialize",
            json!({"protocolVersion":1,"clientCapabilities":{},"clientInfo":{"name":"Orbit","version":env!("CARGO_PKG_VERSION")}}),
        )
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        match step {
            Step::Send(mut msg) => {
                let handoff = images.pending() && (msg["type"] == "user" || msg["method"] == "session/prompt");
                if handoff {
                    let blocks = images.blocks(chat.provider, prompt);
                    if claude {
                        msg["message"]["content"] = blocks;
                    } else {
                        msg["params"]["prompt"] = blocks;
                    }
                }
                let mut line = serde_json::to_vec(&msg)?;
                drop(msg);
                line.push(b'\n');
                timeout(Duration::from_secs(10), input.write_all(&line))
                    .await
                    .context("Agent stopped reading")??;
                if handoff {
                    images.handed_off();
                }
            }
            Step::Done(status) => {
                drop(input);
                if timeout(Duration::from_secs(3), child.wait()).await.is_err() {
                    let _ = child.kill().await;
                }
                return Ok(status);
            }
            Step::Continue => {}
        }
        step = tokio::select! {
            biased;
            _=tokio::time::sleep_until(deadline), if images.pending()=>bail!("Image handoff timed out"),
            control=rx.recv()=>match control.context("Controller disconnected")?{
                Control::Stop=>{
                    let cancel=if claude {
                        json!({"type":"control_request","request_id":Uuid::new_v4(),"request":{"subtype":"interrupt"}})
                    }else{json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":turn.session}})};
                    let _=timeout(Duration::from_secs(1),input.write_all(format!("{cancel}\n").as_bytes())).await;
                    drop(input);
                    if timeout(Duration::from_secs(3),child.wait()).await.is_err(){child.kill().await?;}
                    return Ok("Stopped")
                }
                Control::Decide(request,allow)=>{
                    let response=decision(chat.provider,&request,allow)?;
                    turn.activity("Decision",if allow{"Approved"}else{"Declined"},None);
                    Step::Send(response)
                }
            },
            line=lines.next_line()=>{
                let msg:Value=serde_json::from_str(&line?.context(help)?).context(help)?;
                if !claude && images.pending() && msg["id"]==1 {
                    ensure!(msg["result"]["agentCapabilities"]["promptCapabilities"]["image"]==true,"Antigravity image input unavailable");
                }
                if claude{turn.claude(&msg)?}else{turn.agy(&msg)?}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(provider: &str, mode: &str) -> (Agents, Chat) {
        let project = std::env::current_dir().unwrap().canonicalize().unwrap();
        let agents = Agents {
            state: Mutex::new(Registry {
                projects: vec![Project::new(project.clone())],
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut fields = crate::ui::form(b"prompt=Review");
        fields.insert("project".into(), project.display().to_string());
        fields.insert("provider".into(), provider.into());
        fields.insert("mode".into(), mode.into());
        let (chat, _, _) = agents.launch(&fields).unwrap();
        (agents, chat)
    }

    fn turn<'a>(agents: &'a Agents, chat: &'a Chat) -> Turn<'a> {
        Turn {
            agents,
            chat,
            session: None,
            prompt: "Review",
            partial: String::new(),
            message: 0,
            answered: false,
        }
    }

    #[test]
    fn provider_is_fixed_and_old_history_defaults_to_codex() {
        let (agents, chat) = fixture("claude", "read");
        let mut old = serde_json::to_value(&chat).unwrap();
        old.as_object_mut().unwrap().remove("provider");
        assert_eq!(serde_json::from_value::<Chat>(old).unwrap().provider, Provider::Codex);
        assert!(Provider::parse(Some(&"unknown".to_string())).is_err());
        let mut first = turn(&agents, &chat);
        first.remember(&json!("session-1")).unwrap();
        assert!(first.remember(&json!("session-2")).is_err());
        agents.finish(chat.run, "Completed", None);
        let fields = crate::ui::form(
            format!(
                "prompt=More&id={}&run={}&provider=antigravity&mode=edit",
                chat.id, chat.run
            )
            .as_bytes(),
        );
        let (next, _, _) = agents.launch(&fields).unwrap();
        assert_eq!(next.provider, Provider::Claude);
        assert_eq!(next.thread.as_deref(), Some("session-1"));
        assert!(!next.edit);
    }

    #[test]
    fn claude_streams_without_duplicate_text_and_blocks_unavailable_tools() {
        let (agents, chat) = fixture("claude", "read");
        let mut t = turn(&agents, &chat);
        t.claude(&json!({"type":"system","subtype":"init","session_id":"s"}))
            .unwrap();
        t.claude(&json!({"type":"stream_event","event":{"delta":{"type":"text_delta","text":"Hel"}}}))
            .unwrap();
        t.claude(&json!({"type":"assistant","message":{"content":[{"type":"text","text":"Hello"}]}}))
            .unwrap();
        let req = json!({"type":"control_request","request_id":"a","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"file_path":"test"}}});
        let Step::Send(denied) = t.claude(&req).unwrap() else {
            panic!()
        };
        assert_eq!(denied["response"]["response"]["behavior"], "deny");
        assert!(matches!(
            t.claude(&json!({"type":"result","subtype":"success","result":"Hello"}))
                .unwrap(),
            Step::Done("Completed")
        ));
        let s = agents.state.lock().unwrap();
        assert!(s.active[&chat.run].pending.is_empty());
        assert_eq!(s.chats[0].events.len(), 2);
        assert_eq!(s.chats[0].events[1].text, "Hello");
        let (writer, write_chat) = fixture("claude", "edit");
        turn(&writer, &write_chat).claude(&req).unwrap();
        let w = writer.state.lock().unwrap();
        let response = decision(Provider::Claude, &w.active[&write_chat.run].pending[0].request, true).unwrap();
        assert_eq!(
            response["response"]["response"]["updatedInput"],
            req["request"]["input"]
        );
    }

    #[test]
    fn acp_scopes_permission_to_session_and_never_chooses_always() {
        let (agents, chat) = fixture("antigravity", "read");
        let mut t = turn(&agents, &chat);
        let Step::Send(mode) = t.agy(&json!({"id":2,"result":{"sessionId":"s"}})).unwrap() else {
            panic!()
        };
        assert_eq!(mode["params"]["modeId"], "default");
        let mut req = json!({"id":23,"method":"session/request_permission","params":{"sessionId":"wrong","options":[{"kind":"allow_always","optionId":"always"},{"kind":"allow_once","optionId":"once"}]}});
        assert!(t.agy(&req).is_err());
        req["params"]["sessionId"] = json!("s");
        t.agy(&req).unwrap();
        let s = agents.state.lock().unwrap();
        let answer = decision(Provider::Antigravity, &s.active[&chat.run].pending[0].request, true).unwrap();
        assert_eq!(answer["result"]["outcome"]["optionId"], "once");
        assert_eq!(answer["id"], 23);
        assert_eq!(
            decision(Provider::Antigravity, &req, false).unwrap()["result"]["outcome"]["outcome"],
            "cancelled"
        );
    }
}
