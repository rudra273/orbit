//! Claude Code turns, run as Claude Code's own background sessions (`claude --bg`).
//!
//! The Claude app lists these sessions under their project, which it does not do for `claude -p`.
//! They belong to Claude Code rather than to Orbit, so Orbit follows a turn through the session's
//! transcript and process record. Permission requests arrive through [`gate`].
//!
//! Orbit ends the session process after each turn. The conversation stays, and no idle process is
//! left to collide with the Claude app when the owner continues it there.
use super::*;
use anyhow::bail;
use discover::Phase;
use std::{
    collections::HashSet,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::process::Command;

const TICK: Duration = Duration::from_millis(400);
/// Shorter than the limit on every turn, so an overdue session is ended and not left behind.
const LIMIT: Duration = Duration::from_secs(3500);
/// How long a session may sit idle without having recorded the message.
const START: Duration = Duration::from_secs(30);
const HELP: &str = "Check Claude Code and run claude auth login on your Mac.";

fn tools(edit: bool) -> &'static str {
    if edit {
        "Read,Glob,Grep,Edit,Write,Bash"
    } else {
        "Read,Glob,Grep"
    }
}

/// Run a short `claude` command and return what it printed.
async fn claude(dir: &Path, args: &[&str]) -> Result<String> {
    let mut command = Command::new("claude");
    command
        .args(args)
        .env_clear()
        .current_dir(dir)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    for key in ["HOME", "USER", "PATH", "TMPDIR", "LANG"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    let output = tokio::time::timeout(Duration::from_secs(40), command.output())
        .await
        .context("Claude Code took too long to respond.")?
        .context(HELP)?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr);
    // Trusting a folder is the owner's decision, so Orbit never accepts it.
    ensure!(
        !text.contains("Workspace not trusted"),
        "Claude Code does not trust this folder yet. Run claude there once on the Mac, accept the prompt, then retry."
    );
    ensure!(
        output.status.success(),
        "Claude Code failed. {HELP} {}",
        text.trim().chars().take(300).collect::<String>()
    );
    Ok(text)
}

/// The short ID in `backgrounded · 1a2b3c4d · name`.
fn short_id(output: &str) -> Option<&str> {
    let id = output.lines().find_map(|l| l.strip_prefix("backgrounded · "))?;
    let id = id.split_whitespace().next()?;
    (id.len() == 8 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
}

fn short(thread: &str) -> &str {
    thread.get(..8).unwrap_or(thread)
}

/// Stop a background session and wait until its process is gone. Resuming earlier would make
/// Claude Code copy the conversation under a new ID.
pub(super) async fn end(agents: &Agents, dir: &Path, thread: &str) -> Result<()> {
    let result = claude(dir, &["stop", short(thread)]).await;
    for _ in 0..60 {
        if discover::claude_process(&agents.home, thread).await?.is_none() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    result?;
    bail!("The session is still closing on the Mac. Try again shortly.")
}

/// Claude Code wakes a background session with the options it was first given, and copies it when
/// given new ones. Dropping that saved entry first lets this turn use its own permissions. The
/// conversation itself is kept. Returns `false` when the saved options have to stay.
async fn forget(dir: &Path, thread: &str) -> Result<bool> {
    let list: Vec<Value> = serde_json::from_str(&claude(dir, &["agents", "--json", "--all"]).await?)?;
    let saved = list
        .iter()
        .any(|s| s["kind"] == "background" && s["sessionId"] == thread && s["cwd"].as_str() == dir.to_str());
    // `claude rm` also deletes a worktree that belongs to the session, so never use it in one.
    if saved && dir.join(".git").is_file() {
        return Ok(false);
    }
    if saved {
        claude(dir, &["rm", short(thread)]).await?;
    }
    Ok(true)
}

/// Attached images, in a folder this session may read. Removed when the turn ends.
struct Attachments(tempfile::TempDir);

impl Attachments {
    fn save(images: &mut Images) -> Result<Option<Self>> {
        if !images.pending() {
            return Ok(None);
        }
        // Readable by this user only.
        let dir = tempfile::Builder::new().prefix("orbit-images-").tempdir()?;
        for (i, bytes) in images.take().into_iter().enumerate() {
            std::fs::write(dir.path().join(format!("{}.jpg", i + 1)), bytes)?;
        }
        images.handed_off();
        Ok(Some(Self(dir)))
    }

    fn mention(&self, prompt: &str) -> Result<String> {
        let mut paths: Vec<_> = std::fs::read_dir(self.0.path())?.flatten().map(|e| e.path()).collect();
        paths.sort();
        let list: String = paths.iter().map(|p| format!("\n- {}", p.display())).collect();
        Ok(format!("{prompt}\n\nRead the attached images first:{list}"))
    }
}

struct Turn<'a> {
    agents: &'a Agents,
    chat: &'a Chat,
    transcript: PathBuf,
    /// How much of the transcript was read.
    offset: u64,
    prompted: bool,
    answered: bool,
    failure: Option<String>,
    usage: HashMap<String, (u64, u64)>,
    asks: HashMap<Uuid, gate::Ask>,
}

impl<'a> Turn<'a> {
    fn new(agents: &'a Agents, chat: &'a Chat, thread: &str, offset: u64) -> Self {
        Self {
            agents,
            chat,
            transcript: discover::claude_transcript(&agents.home, &chat.project, thread),
            offset,
            prompted: false,
            answered: false,
            failure: None,
            usage: HashMap::new(),
            asks: HashMap::new(),
        }
    }

    fn activity(&self, kind: &str, text: &str, item: Option<&str>) {
        let key = item.map(|id| format!("{}:{id}", self.chat.run));
        self.agents.update(self.chat.run, |c, _| c.add(kind, text, key));
    }

    /// Read complete records added since the last call. Returns whether there were any.
    fn read(&mut self) -> Result<bool> {
        let mut file = match File::open(&self.transcript) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            file => file?,
        };
        file.seek(SeekFrom::Start(self.offset))?;
        let mut bytes = vec![];
        file.read_to_end(&mut bytes)?;
        let Some(end) = bytes.iter().rposition(|b| *b == b'\n') else {
            return Ok(false);
        };
        self.offset += end as u64 + 1;
        for line in bytes[..end].split(|b| *b == b'\n') {
            if let Ok(record) = serde_json::from_slice(line) {
                self.record(&record);
            }
        }
        Ok(true)
    }

    fn record(&mut self, m: &Value) {
        if m["isSidechain"] == true || m["isMeta"] == true {
            return;
        }
        let message = &m["message"];
        match m["type"].as_str() {
            Some("user") => self.prompted = true,
            Some("assistant") => {
                let text = history::text_blocks(&message["content"]);
                if m["isApiErrorMessage"] == true {
                    self.failure = Some(text);
                    return;
                }
                self.failure = None;
                if !text.trim().is_empty() {
                    self.activity("Claude Code", &text, m["uuid"].as_str());
                    self.answered = true;
                }
                for block in message["content"].as_array().into_iter().flatten() {
                    if block["type"] == "tool_use" {
                        let name = block["name"].as_str().unwrap_or("Claude tool");
                        self.activity("Tool", name, block["id"].as_str());
                    }
                }
                // Each block of one message repeats that message's usage.
                if let Some(id) = message["id"].as_str() {
                    let count = |key: &str| message["usage"][key].as_u64().unwrap_or_default();
                    self.usage
                        .insert(id.into(), (count("input_tokens"), count("output_tokens")));
                }
            }
            _ => {}
        }
    }

    fn ask(&mut self, ask: gate::Ask) -> Result<()> {
        if !tools(self.chat.edit).split(',').any(|t| t == ask.tool) {
            let _ = ask.reply.send(false);
            return Ok(());
        }
        let details = serde_json::to_string_pretty(&json!({"cwd":self.chat.project,"changes":ask.input}))?;
        ensure!(
            details.len() <= 256 * 1024,
            "This request is too long to show safely, so it can’t be approved here."
        );
        let id = Uuid::new_v4();
        let kind = format!("Claude Code · {}", ask.tool);
        self.agents.update(self.chat.run, |_, pending| {
            pending.push(Approval {
                lifetime: Default::default(),
                id,
                kind,
                details,
                request: json!(id),
            })
        });
        self.asks.insert(id, ask);
        Ok(())
    }

    fn decide(&mut self, request: &Value, allow: bool) {
        let id = request.as_str().and_then(|id| Uuid::parse_str(id).ok());
        let sent = id
            .and_then(|id| self.asks.remove(&id))
            .is_some_and(|ask| ask.reply.send(allow).is_ok());
        let text = match (sent, allow) {
            (false, _) => "Already answered on the Mac",
            (_, true) => "Approved",
            (_, false) => "Declined",
        };
        self.activity("Decision", text, None);
    }

    /// Drop requests that were answered on the Mac.
    fn withdraw(&mut self) {
        let gone: HashSet<Uuid> = self
            .asks
            .iter()
            .filter(|(_, ask)| ask.reply.is_closed())
            .map(|(id, _)| *id)
            .collect();
        if !gone.is_empty() {
            self.asks.retain(|id, _| !gone.contains(id));
            self.agents.update(self.chat.run, |_, pending| {
                pending.retain(|a| !gone.contains(&a.id));
            });
        }
    }

    fn outcome(&self) -> Result<&'static str> {
        if let Some(failure) = &self.failure {
            bail!("Claude Code failed. {HELP} {failure}")
        }
        ensure!(self.answered, "Claude Code ended without an answer. {HELP}");
        let (input, output) = self.usage.values().fold((0, 0), |a, u| (a.0 + u.0, a.1 + u.1));
        self.agents.usage(
            self.chat,
            &json!({"usage":{"input_tokens":input,"output_tokens":output}}),
        );
        Ok("Completed")
    }
}

/// Start the session and return its full ID.
async fn start(agents: &Agents, chat: &Chat, prompt: &str, images: Option<&Path>) -> Result<String> {
    let settings = agents.gate.settings()?.to_string();
    let title = chat.title.split_whitespace().collect::<Vec<_>>().join(" ");
    let name = format!("--name={title}");
    let mut args = vec![
        "--bg",
        &name,
        "--restricted",
        "--strict-mcp-config",
        "--permission-mode",
        "manual",
        "--tools",
        tools(chat.edit),
        "--settings",
        &settings,
    ];
    if let Some(dir) = images {
        args.extend(["--add-dir", dir.to_str().context("Unsupported path")?]);
    }
    if let Some(thread) = &chat.thread {
        ensure!(
            discover::claude_process(&agents.home, thread).await?.is_none(),
            "This session was just opened on the Mac. Try again."
        );
        if !forget(&chat.project, thread).await? {
            args.truncate(1);
        }
        args.extend(["--resume", thread]);
    }
    args.extend(["--", prompt]);
    let output = claude(&chat.project, &args).await?;
    let id = short_id(&output).context("Claude Code did not start a session. Update Claude Code on the Mac.")?;
    for _ in 0..50 {
        if let Some(thread) = discover::claude_thread(&agents.home, id) {
            if chat.thread.as_ref().is_some_and(|t| *t != thread) {
                let _ = end(agents, &chat.project, &thread).await;
                bail!("Claude Code opened a copy of this conversation, so Orbit stopped it. Try again.");
            }
            return Ok(thread);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let _ = claude(&chat.project, &["stop", id]).await;
    bail!("Claude Code started a session that Orbit could not follow, so Orbit stopped it. Try again.")
}

pub(super) async fn execute(
    agents: &Agents,
    chat: &Chat,
    prompt: &str,
    mut rx: mpsc::UnboundedReceiver<Control>,
    mut images: Images,
) -> Result<&'static str> {
    let attachments = Attachments::save(&mut images)?;
    let prompt = match &attachments {
        Some(files) => files.mention(prompt)?,
        None => prompt.to_owned(),
    };
    let offset = chat
        .thread
        .as_deref()
        .and_then(|t| {
            discover::claude_transcript(&agents.home, &chat.project, t)
                .metadata()
                .ok()
        })
        .map_or(0, |m| m.len());
    let folder = attachments.as_ref().map(|f| f.0.path());
    let thread = start(agents, chat, &prompt, folder).await?;
    let mut turn = Turn::new(agents, chat, &thread, offset);
    let result = tokio::time::timeout(LIMIT, follow(&mut turn, &thread, &mut rx))
        .await
        .unwrap_or_else(|_| Err(anyhow::anyhow!("The task ran for over an hour and was stopped.")));
    // Unanswered requests must not outlive the turn.
    turn.asks.clear();
    let ended = end(agents, &chat.project, &thread).await;
    match (result, ended) {
        (Ok("Stopped"), Err(error)) => Err(error),
        (result, _) => result,
    }
}

async fn follow(turn: &mut Turn<'_>, thread: &str, rx: &mut mpsc::UnboundedReceiver<Control>) -> Result<&'static str> {
    let agents = turn.agents;
    agents.remember(turn.chat.run, thread.to_owned());
    let (tx, mut asks) = mpsc::unbounded_channel();
    let _pass = agents.gate.admit(thread, tx);
    if let Some(process) = discover::claude_process(&agents.home, thread).await? {
        agents.register(turn.chat.run, u32::try_from(process.pid).ok()).await;
    }
    let began = Instant::now();
    let mut quiet = 0;
    let mut waiting = 0;
    loop {
        tokio::select! {
            control = rx.recv() => match control.context("Orbit lost contact with the agent.")? {
                Control::Stop => return Ok("Stopped"),
                Control::Decide(request, allow) => turn.decide(&request, allow),
            },
            Some(ask) = asks.recv() => turn.ask(ask)?,
            _ = tokio::time::sleep(TICK) => {
                turn.withdraw();
                let phase = discover::claude_process(&agents.home, thread).await?.map(|p| p.phase);
                let news = turn.read()?;
                if phase.is_none() {
                    return turn.outcome();
                }
                if phase == Some(Phase::Waiting) && turn.asks.is_empty() {
                    waiting += 1;
                    if waiting == 10 {
                        turn.activity("Progress", "Waiting for an answer in Claude Code on the Mac.", None);
                    }
                } else {
                    waiting = 0;
                }
                // The record can trail the status for a moment, so require a short calm.
                quiet = if phase == Some(Phase::Idle) && !news { quiet + 1 } else { 0 };
                let settled = turn.prompted && (turn.answered || turn.failure.is_some());
                if quiet >= 3 && (settled || began.elapsed() > START) {
                    return turn.outcome();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn fixture(edit: bool) -> (tempfile::TempDir, Agents, Chat) {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().canonicalize().unwrap();
        let agents = Agents {
            home: project.clone(),
            ..Default::default()
        };
        agents
            .state
            .lock()
            .unwrap()
            .projects
            .push(Project::new(project.clone()));
        let mut fields = crate::ui::form(b"prompt=Review&provider=claude");
        fields.insert("project".into(), project.display().to_string());
        fields.insert("mode".into(), if edit { "edit" } else { "read" }.into());
        let (chat, _, _) = agents.launch(&fields).unwrap();
        (dir, agents, chat)
    }

    #[test]
    fn session_id_comes_from_the_confirmation_only() {
        assert_eq!(
            short_id("backgrounded · 14fe3481 · Fix (idle)\n  hint"),
            Some("14fe3481")
        );
        assert_eq!(short_id("backgrounded · 14fe3481"), Some("14fe3481"));
        assert_eq!(short_id("error: 14fe3481"), None);
        assert_eq!(short_id("backgrounded · ../../ab · x"), None);
    }

    #[test]
    fn a_turn_reads_only_its_own_complete_records() {
        let (_dir, agents, chat) = fixture(false);
        let path = discover::claude_transcript(&agents.home, &chat.project, "t");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let answer = |id: &str, text: &str| {
            json!({"type":"assistant","uuid":id,"message":{"id":"m","usage":{"input_tokens":2,"output_tokens":3},
                "content":[{"type":"text","text":text}]}})
            .to_string()
        };
        let mut file = File::create(&path).unwrap();
        writeln!(file, "{}", answer("a", "Earlier turn")).unwrap();
        let mut turn = Turn::new(&agents, &chat, "t", path.metadata().unwrap().len());
        assert!(!turn.read().unwrap());
        assert!(turn.outcome().is_err());
        let last = answer("c", "Second");
        write!(
            file,
            "{}\n{}\n{}",
            json!({"type":"user"}),
            answer("b", "First"),
            &last[..20]
        )
        .unwrap();
        assert!(turn.read().unwrap());
        assert!(turn.prompted && turn.answered);
        assert!(!turn.read().unwrap());
        writeln!(file, "{}", &last[20..]).unwrap();
        turn.read().unwrap();
        assert_eq!(turn.outcome().unwrap(), "Completed");
        let state = agents.state.lock().unwrap();
        let texts: Vec<_> = state.chats[0].events.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(texts, ["Review", "First", "Second", "Turn · 2 input · 3 output"]);
        drop(state);
        turn.record(&json!({"type":"assistant","isApiErrorMessage":true,"message":{"content":"Not logged in"}}));
        assert!(turn.outcome().unwrap_err().to_string().contains("Not logged in"));
    }

    #[tokio::test]
    async fn requests_follow_the_chat_mode_and_can_be_withdrawn() {
        for edit in [false, true] {
            let (_dir, agents, chat) = fixture(edit);
            let mut turn = Turn::new(&agents, &chat, "t", 0);
            let request = || {
                let (reply, answer) = tokio::sync::oneshot::channel();
                let ask = gate::Ask {
                    tool: "Write".into(),
                    input: json!({"file_path":"x"}),
                    reply,
                };
                (ask, answer)
            };
            let pending = || {
                let state = agents.state.lock().unwrap();
                state.active[&chat.run]
                    .pending
                    .iter()
                    .map(|a| a.request.clone())
                    .collect::<Vec<_>>()
            };
            let (ask, answer) = request();
            turn.ask(ask).unwrap();
            if !edit {
                assert!(!answer.await.unwrap());
                assert!(pending().is_empty());
                continue;
            }
            turn.decide(&pending()[0], true);
            assert!(answer.await.unwrap());
            let (ask, answer) = request();
            turn.ask(ask).unwrap();
            assert_eq!(pending().len(), 2);
            drop(answer);
            turn.withdraw();
            assert_eq!(pending().len(), 1);
        }
    }
}
